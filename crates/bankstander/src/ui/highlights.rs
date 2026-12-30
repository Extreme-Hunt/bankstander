//! The Highlights screen: the open account's `Highlights/` folder, shown and edited. Two
//! underline tabs, "NPC highlights · N" (the NPCs tagged with Tag-all, each with its menu
//! options on a muted second line) and "Tile markers · N" (the marked tiles grouped by
//! place, each with its floor). Each list has a search (NPC names; place names). Under the
//! NPC list a muted line says the highlighted ground items are on Ground items. What the
//! folder has that isn't shown (files the app doesn't read, files it can't, lines of
//! another shape) is listed muted under the lists, with why, and is never edited; a folder
//! that can't be read says so, and nothing can be changed.
//!
//! Editing: a row's ✕ (or Untag, for a tag, or Remove, for a marker, in its hold menu)
//! takes it off, with an Undo toast.
//! "+ Tag all…" opens the add dialog over the NPCs the game menus know (tap one to tag it;
//! a tick on those tagged already). "+ Mark a tile…" opens the map to mark tiles: a tap
//! picks a tile, the bar's "Mark x, y" marks it on the floor shown, and the map stays
//! until Done. A marker shown on the map can be moved (Move…: pick where it goes, then
//! "Move to x, y") or removed. Back or Escape cancels a pick or a move first.
//!
//! A tapped tile marker is shown on the map (`ui::map`): on a phone the map is a page of
//! its own (Back returns to the list as it was), on a wide window it sits beside the
//! list and a picked row centres it (with none picked it shows the first place); there
//! marking and moving happen in that pane, the list beside it.
//!
//! The rows are drawn only where they are in view, so a folder of thousands of markers
//! costs a frame what a few do.

use std::sync::{Arc, Weak};

use eframe::egui::{self, vec2, Align, Frame, Layout, Margin, RichText, Role, Sense, TextStyle, Ui, UiBuilder, WidgetInfo};
use osrs_formats::{floor_name, options_line, region_of, same_tag, strip_markup, Highlights, KeptWhy, TileMarker};
use osrs_menus::MenuIndex;

use crate::add_dialog::{AddDialog, AddEvent, AddRow, DONE};
use crate::app::count_label;
use crate::controller::ToastAction;
use crate::highlights_state::{matching, tag_choices, LabelIndex, Place, PlaceCache, TagChoice};
use crate::drawn_map::DrawnMap;
use crate::session::{HighlightsRead, Session};
use crate::text_input;
use crate::ui::layout::{self, Room, READABLE_W};
use crate::ui::map::{self, MapMarks, MapView, Tile, FLOORS};
use crate::ui::widgets::{self, MenuEntry};
use crate::ui::{picker, session_bar, theme};

/// The tabs' names (each shown with its count).
pub(crate) const TAGS_TAB: &str = "NPC highlights";
pub(crate) const MARKERS_TAB: &str = "Tile markers";
/// The one muted line under the NPC highlights list.
pub(crate) const GROUND_LINE: &str = "Highlighted ground items are on Ground items.";
/// Nothing tagged: what it says, and how a tag is made.
pub(crate) const NO_TAGS: &str = "No NPC highlights yet.";
pub(crate) const NO_TAGS_HOW: &str = "Tag all\u{2026} highlights every NPC of a name, as Tag-all does in the game.";
/// Nothing marked, and how a tile is marked.
pub(crate) const NO_MARKERS: &str = "No tiles marked.";
pub(crate) const NO_MARKERS_HOW: &str = "Mark a tile\u{2026} opens the map.";
/// On Tile markers while the game menus aren't built (and so no map labels).
pub(crate) const BUILD_MENUS: &str = "The game menus aren't built yet, so places are named by position. Build them in Settings.";
/// On Tile markers while the game menus are built without place names: built by an older
/// version, or the cache's map couldn't be read. Refresh menus tries again.
pub(crate) const NO_LABELS: &str = "The game menus have no place names, so places are named by position. Refresh them in Settings.";
/// On NPC highlights while the game menus aren't built: Tag all has no NPC names.
pub(crate) const TAGS_BUILD_MENUS: &str = "The game menus aren't built yet, so NPC names and map labels are missing. Build them in Settings.";
/// On NPC highlights while the game menus were built by a version that kept no NPC tags.
pub(crate) const TAGS_REFRESH_MENUS: &str = "The game menus have no NPC names, so Tag all\u{2026} has none to offer. Refresh menus in Settings.";
/// Over the files and lines kept as they are.
pub(crate) const KEPT_HEAD: &str = "Not shown, kept as they are";
/// The NPC tags' file is there but can't be read (never taken for no tags).
pub(crate) const TAGS_UNREADABLE: &str = "The NPC highlights file can't be read.";
/// A region's tile markers file is there but can't be read.
pub(crate) const MARKERS_UNREADABLE: &str = "Some tile marker files can't be read.";
/// Under a folder that can't be read: nothing here changes it.
pub(crate) const READ_ONLY: &str = "Nothing here can be changed until the folder can be read.";
/// Over a folder that can't be read, then why (its file by name: see `session`).
pub(crate) const UNREADABLE: &str = "Highlights can't be read: ";
/// Its button: reads the folder again.
pub(crate) const TRY_AGAIN: &str = "Try again";

/// The bottom bar's buttons.
pub(crate) const TAG_ALL: &str = "+ Tag all\u{2026}";
pub(crate) const MARK_A_TILE: &str = "+ Mark a tile\u{2026}";
/// The Tag all dialog's title.
pub(crate) const TAG_TITLE: &str = "Tag all NPCs";
/// The Tag all dialog's hint with an empty box, in the platform's word.
pub(crate) fn tag_hint() -> String {
    format!("{} a name to tag every NPC of that name and these options, as Tag-all does in the game. A tick marks the ones tagged already.", widgets::tap_word())
}

/// Where the map would be beside the list, with no tile marked.
pub(crate) const MAP_HINT: &str = "Pick a marker to see it on the map.";
/// The map page's way back.
pub(crate) const BACK_TO_LIST: &str = "Back to tile markers";
/// The marking map's title, and its place search.
pub(crate) const MARK_TITLE: &str = "Mark a tile";
pub(crate) const SEARCH_PLACES: &str = "Search places";
/// The map's bar.
pub(crate) const MOVE: &str = "Move\u{2026}";
pub(crate) const REMOVE: &str = "Remove";
/// A tag's ✕ and hold-menu entry: tags are untagged, markers removed.
pub(crate) const UNTAG: &str = "Untag";
pub(crate) const CANCEL: &str = "Cancel";
/// The map bar's Undo of the edit just made.
const UNDO: &str = "Undo";
/// Marking or moving with no tile picked yet: the button, and what to do.
pub(crate) const MARK_NONE: &str = "Mark";
pub(crate) const MOVE_NONE: &str = "Move to";
pub(crate) fn pick_hint() -> String {
    format!("{} a tile to pick it.", widgets::tap_word())
}
pub(crate) fn move_hint() -> String {
    format!("{} the tile it should go to. Switch floor first to move it up or down.", widgets::tap_word())
}
/// The bar's button that marks the tile picked.
pub(crate) fn mark_label(t: Tile) -> String {
    format!("Mark {}, {}", t.x, t.y)
}
/// The bar's button that moves the marker to the tile picked.
pub(crate) fn move_label(t: Tile) -> String {
    format!("Move to {}, {}", t.x, t.y)
}
/// The tile picked, while marking.
pub(crate) fn picked_line(t: Tile, plane: u8) -> String {
    format!("Picked {}, {} \u{b7} {}", t.x, t.y, floor_name(plane))
}
/// The tile picked is marked on the floor shown already (so it can't be marked again).
pub(crate) fn marked_already(t: Tile) -> String {
    format!("{}, {} is marked on this floor already.", t.x, t.y)
}

/// Where marking opens with nowhere looked yet and nothing marked this run: Lumbridge.
const LUMBRIDGE: (i32, i32, u8) = (3222, 3218, 0);
/// How many place names the marking map's search lists.
const PLACE_RESULTS: usize = 5;
/// The tile markers' list beside the map: this share of the width, within these.
const LIST_SHARE: f32 = 0.35;
const LIST_MIN_W: f32 = 360.0;
const LIST_MAX_W: f32 = 420.0;

/// The NPC tags' file (its kept lines are listed under the NPC highlights).
const GROUPS_FILE: &str = "groups_hl.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Tab {
    #[default]
    Tags,
    Markers,
}

/// What the map is for: showing the markers, marking tiles, or moving the marker whose
/// key is `key`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum MapMode {
    #[default]
    View,
    Mark,
    Move { key: String },
}

/// An edit asked for this frame, made once the screen is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Tag(String, [String; 5]),
    Untag(String),
    Mark(Tile, u8),
    Unmark(String),
    Move(String, Tile, u8),
}

#[derive(Default)]
pub struct HighlightsView {
    tab: Tab,
    filter: String,
    /// Ctrl+F: the search field takes keyboard focus on its next draw.
    pub(crate) focus_search: bool,
    /// The tile markers' places, kept for the visit.
    places: PlaceCache,
    /// The tile marker tapped, by its key.
    selected: Option<String>,
    /// The frame this screen was last drawn in: a gap means a new visit.
    drawn: Option<u64>,
    /// Where the map looks.
    map: MapView,
    /// Narrow: the map page is open (over the list, which keeps its scroll).
    map_open: bool,
    /// The map has been put somewhere this visit (else, with no marker picked, it goes to
    /// the first place).
    map_placed: bool,
    /// Whether the game menus were built when the list was opened: the line about place
    /// names says what the grouping shown was made with, not what came since.
    built_on_entry: bool,
    /// What the map is for.
    mode: MapMode,
    /// The tile picked to mark or to move to (on the floor shown).
    picked: Option<Tile>,
    /// The marking map's place search.
    place_query: String,
    /// The tile last marked this run (marking opens there when nowhere was looked yet).
    last_marked: Option<(i32, i32, u8)>,
    /// Where the marking map looked when it closed, for the app to keep (`take_looked`).
    looked: Option<(i32, i32, u8)>,
    /// Marking or a move began this frame: an Undo toast left from the list goes, off
    /// the map (`take_map_begun`).
    map_begun: bool,
    /// Tag all's dialog, while open.
    add: AddDialog,
    /// Tag all's NPCs as listed, worked out once per game menus: those they were worked
    /// out from (none without menus), held weakly so no other menus can take their place.
    choices: Option<(Option<Weak<MenuIndex>>, Vec<TagChoice>)>,
    /// Why the last edit was refused (shown in the bar, over its buttons).
    error: Option<String>,
    /// The Undo of the edit just made in the map's bar, shown in that bar in place of its
    /// hint (`show_snack`): its text and its Undo.
    snack: Option<(String, ToastAction)>,
    /// The map bar's Undo pressed, for the app to do (`take_undo`).
    undo: Option<ToastAction>,
    /// The edit made this frame came from the map's bar, which is still shown: its Undo
    /// goes there (`takes_snack`), not in a toast over the map.
    bar_edit: bool,
    /// "Try again" pressed under a folder that can't be read, for the app to do
    /// (`take_try_again`).
    try_again: bool,
}

/// One row of a list: all are one height, so only those in view are laid out.
#[derive(Debug, Clone, Copy)]
enum Row {
    /// An NPC tag (index into the tags).
    Tag(usize),
    /// A place's heading (index into the places).
    Place(usize),
    /// A tile marker (index into the markers).
    Marker(usize),
    KeptHead,
    /// The line saying where the highlighted ground items are (under the NPC list).
    GroundLine,
    /// That line over the kept files' heading, in one row.
    GroundAndKeptHead,
    /// A kept file (index into the kept).
    Kept(usize),
}

/// What the list did this frame: a marker tapped (by key), an edit asked for.
#[derive(Default)]
struct ListOut {
    tapped: Option<String>,
    act: Option<Act>,
}

impl HighlightsView {
    /// Back (or Escape): a move under way is cancelled first; while marking, a tile picked
    /// is let go, then the marking map closes; then the map page closes, then a tapped
    /// marker is let go; else nothing of its own to close.
    pub fn back(&mut self) -> bool {
        self.clear_notes();
        match self.mode {
            MapMode::Move { .. } => {
                self.mode = MapMode::View;
                self.picked = None;
                return true;
            }
            MapMode::Mark => {
                if self.picked.take().is_none() {
                    self.leave_mark();
                }
                return true;
            }
            MapMode::View => {}
        }
        if std::mem::take(&mut self.map_open) {
            return true;
        }
        self.selected.take().is_some()
    }

    /// Lets go of why the last edit was refused and of the map bar's Undo: what they were
    /// about is no longer shown (a new pick, a move begun, the map left).
    fn clear_notes(&mut self) {
        self.error = None;
        self.snack = None;
    }

    /// Whether the edit made this frame should offer its Undo in the map's bar rather than
    /// in a toast (where it would cover the map); asked once, after the frame's `ui`.
    pub fn takes_snack(&mut self) -> bool {
        std::mem::take(&mut self.bar_edit)
    }

    /// Shows the Undo `toast` (a snack) in the map's bar, in place of its hint.
    pub fn show_snack(&mut self, toast: &crate::controller::Toast) {
        self.snack = toast.actions.first().map(|(_, a)| (toast.text.clone(), a.clone()));
    }

    /// "Try again", once pressed: the app reads the folder again (a disk check).
    pub fn take_try_again(&mut self) -> bool {
        std::mem::take(&mut self.try_again)
    }

    /// The map bar's Undo, once pressed: the app does it as a toast's.
    pub fn take_undo(&mut self) -> Option<ToastAction> {
        self.undo.take()
    }

    /// The Undo shown in the map's bar, if one is (tests).
    #[cfg(test)]
    pub(crate) fn snack_for_test(&self) -> Option<&str> {
        self.snack.as_ref().map(|(t, _)| t.as_str())
    }

    /// Takes `why` as a refusal of the last edit (tests).
    #[cfg(test)]
    pub(crate) fn refuse_for_test(&mut self, why: &str) {
        self.error = Some(why.to_owned());
    }

    /// Why the last edit was refused, if it was and still shows (tests).
    #[cfg(test)]
    pub(crate) fn error_for_test(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether marking or a move began this frame, once: the app then takes down an Undo
    /// toast left from an edit in the list (it would cover the map; Undo stays in the
    /// top bar).
    pub fn take_map_begun(&mut self) -> bool {
        std::mem::take(&mut self.map_begun)
    }

    /// Where the marking map looked when it last closed, once: the app keeps it as the
    /// device's `map_at` setting, where marking opens next time.
    pub fn take_looked(&mut self) -> Option<(i32, i32, u8)> {
        self.looked.take()
    }

    /// Where the map looks (tests).
    #[cfg(test)]
    pub(crate) fn map_for_test(&self) -> MapView {
        self.map
    }

    /// Makes the map look at `view` (tests).
    #[cfg(test)]
    pub(crate) fn set_map_for_test(&mut self, view: MapView) {
        self.map = view;
    }

    /// The marker tapped, by its key, if one is (tests).
    #[cfg(test)]
    pub(crate) fn selected_for_test(&self) -> Option<String> {
        self.selected.clone()
    }

    /// What the map is for (tests).
    #[cfg(test)]
    pub(crate) fn mode_for_test(&self) -> MapMode {
        self.mode.clone()
    }

    /// Puts what only makes sense in one account in place: the Markers tab, a search, Mark
    /// mode with a picked tile, a selected marker, a refusal (tests).
    #[cfg(test)]
    pub(crate) fn set_stale_for_test(&mut self) {
        self.tab = Tab::Markers;
        self.filter = "cow".into();
        self.mode = MapMode::Mark;
        self.picked = Some(Tile { x: 3200, y: 3200 });
        self.selected = Some("12850_thl.json|0".into());
        self.error = Some("refused".into());
    }

    /// Whether anything [`Self::set_stale_for_test`] puts in place is still there (tests).
    #[cfg(test)]
    pub(crate) fn stale_for_test(&self) -> bool {
        self.tab != Tab::Tags || !self.filter.is_empty() || self.mode != MapMode::View || self.picked.is_some() || self.selected.is_some() || self.error.is_some()
    }

    /// The places' cache (tests).
    #[cfg(test)]
    pub(crate) fn places_for_test(&self) -> &PlaceCache {
        &self.places
    }

    /// `session`: the open account's (its Highlights shown and edited). `menus`: the game
    /// menus, if built (Tag all's NPCs); `labels`: their map labels, if they have them
    /// (places are named by them, as they were when the list was opened). `tiles`: the
    /// map's pictures. `map_at`: where marking last looked on this device, if anywhere.
    /// `can_check`: the folder can be read again now (its "Try again" works when it can't
    /// be read).
    #[allow(clippy::too_many_arguments)]
    pub fn ui(&mut self, ui: &mut Ui, room: &Room, session: &mut Session, menus: Option<&Arc<MenuIndex>>, labels: Option<&Arc<LabelIndex>>, tiles: &mut DrawnMap, map_at: Option<(i32, i32, u8)>, can_check: bool) {
        let read = session.highlights();
        let menus_built = menus.is_some();
        let frame = ui.ctx().cumulative_frame_nr();
        let entering = self.drawn.is_none_or(|f| f + 1 < frame);
        self.drawn = Some(frame);
        if entering {
            self.map_open = false;
            self.map_placed = false;
            self.built_on_entry = menus_built;
            self.leave_mark();
            self.clear_notes();
        }
        self.bar_edit = false;
        let was_view = self.mode == MapMode::View;
        // The bar's Undo is of the edit just made: another edit, an undo or a save ends it.
        if let Some((_, ToastAction::Undo(revision, _))) = &self.snack {
            if *revision != session.revision() {
                self.snack = None;
            }
        }
        let h = match &*read {
            HighlightsRead::Read(h) => h,
            HighlightsRead::Unreadable(why) => {
                // Nothing to add to: the job strip on its own.
                session_bar::job_strip(ui, room);
                // Often the game writing a file as it was read: "Try again" reads it again.
                let text = format!("{UNREADABLE}{why}");
                self.try_again |= Frame::new().inner_margin(Margin::same(theme::SPACE_M as i8)).show(ui, |ui| widgets::danger_note(ui, &text, TRY_AGAIN, can_check)).inner;
                return widgets::note(ui, RichText::new(READ_ONLY).color(theme::MUTED));
            }
        };
        self.let_go_of_gone(h);
        let editable = session.highlights_editable().is_ok();
        let beside = room.size.map_beside() && self.tab == Tab::Markers;
        let selected = self.selected_index(h);
        let page = !beside && self.tab == Tab::Markers && (self.mode != MapMode::View || (self.map_open && selected.is_some()));
        let mut act = None;
        let mut from_bar = false;
        let mut places = std::mem::take(&mut self.places);
        if page {
            // The page's own bar is the screen's: its job strip with it.
            let ps = places.places(&read, labels, entering);
            act = self.map_pane(ui, room, tiles, h, ps, labels, editable, true);
            from_bar = act.is_some();
        } else {
            self.map_open = false;
            // The bar holds why an edit was refused, unless the map's own bar beside does.
            let map_bar = beside && (self.mode != MapMode::View || selected.is_some());
            self.action_bar(ui, room, h, menus, editable, !map_bar);
            let out = if beside {
                let w = (ui.available_width() * LIST_SHARE).clamp(LIST_MIN_W, LIST_MAX_W);
                let out = egui::Panel::left("hl-list")
                    .exact_size(w)
                    .resizable(false)
                    .frame(Frame::new().fill(theme::BG))
                    .show(ui, |ui| self.list(ui, &read, h, &mut places, menus, labels, editable, entering))
                    .inner;
                egui::CentralPanel::default().frame(Frame::new().fill(theme::BG)).show(ui, |ui| {
                    let ps = places.places(&read, labels, false);
                    let subject = selected.or_else(|| ps.first().and_then(|p| p.markers.first().copied()));
                    if let Some(m) = subject.filter(|_| !self.map_placed && self.mode == MapMode::View) {
                        self.map.centre_on(&h.markers[m]);
                        self.map_placed = true;
                    }
                    if let Some(a) = self.map_pane(ui, room, tiles, h, ps, labels, editable, false) {
                        act = Some(a);
                        from_bar = true;
                    }
                });
                out
            } else {
                self.list(ui, &read, h, &mut places, menus, labels, editable, entering)
            };
            if let Some(a) = out.act {
                act = Some(a);
                from_bar = false;
            }
            if let Some(key) = out.tapped {
                if self.mode != MapMode::View {
                    self.leave_mode();
                }
                self.clear_notes();
                if let Some(m) = h.markers.iter().find(|m| m.key == key) {
                    self.map.centre_on(m);
                }
                self.selected = Some(key);
                self.map_placed = true;
                self.map_open = !beside;
            }
        }
        self.places = places;
        if let Some(a) = self.tag_dialog(ui.ctx(), h, menus) {
            act = Some(a);
            from_bar = false;
        }
        // Delete takes off the marker selected (not while typing, or under a dialog or menu).
        let free = !ui.ctx().text_edit_focused() && !self.add.is_open() && !ui.ctx().memory(|m| m.top_modal_layer().is_some()) && !egui::Popup::is_any_open(ui.ctx());
        if editable && free && self.tab == Tab::Markers && self.mode == MapMode::View {
            if let Some(key) = self.selected.clone() {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                    act = Some(Act::Unmark(key));
                    from_bar = false;
                }
            }
        }
        if let Some(a) = act {
            self.apply(session, a);
            // Its Undo in the map's bar while that bar stays (a mark, a move; not a remove,
            // which closes the marker's map).
            self.bar_edit = from_bar && (self.mode != MapMode::View || self.selected.is_some());
            ui.ctx().request_repaint();
        }
        // Where the marking map opens: where it last looked, else the tile last marked
        // this run, else Lumbridge.
        self.open_mark_at(map_at);
        self.map_begun |= was_view && self.mode != MapMode::View;
    }

    /// The bottom bar (or the top bar's slot): "+ Tag all…" on NPC highlights, "+ Mark a
    /// tile…" on Tile markers; with why the last edit was refused (`with_error`) over it.
    fn action_bar(&mut self, ui: &mut Ui, room: &Room, h: &Highlights, menus: Option<&Arc<MenuIndex>>, editable: bool, with_error: bool) {
        let on_top = room.top_slot.is_some();
        let tab = self.tab;
        let tags_ok = editable && unreadable_files(Tab::Tags, h).is_empty() && menus.is_some_and(|m| m.npc_tags().is_some());
        let mark_ok = editable && self.mode == MapMode::View;
        let mut open = false;
        widgets::action_bar(ui, room, "hl-actions", |ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                if with_error && !on_top {
                    self.error_line(ui);
                }
                let (text, ok) = match tab {
                    Tab::Tags => (TAG_ALL, tags_ok),
                    Tab::Markers => (MARK_A_TILE, mark_ok),
                };
                ui.add_enabled_ui(ok, |ui| open = widgets::action_button(ui, text).clicked());
            });
        });
        if !open {
            return;
        }
        self.clear_notes();
        match tab {
            Tab::Tags => self.add.open("hl-tag-all", TAG_TITLE, &tag_hint(), DONE),
            Tab::Markers => self.start_mark(),
        }
    }

    /// Why the last edit was refused, if it was.
    fn error_line(&self, ui: &mut Ui) {
        if let Some(e) = &self.error {
            ui.add(egui::Label::new(RichText::new(e).small().color(theme::DANGER)).wrap());
        }
    }

    /// The index of the marker selected, if it is shown.
    fn selected_index(&self, h: &Highlights) -> Option<usize> {
        let key = self.selected.as_ref()?;
        h.markers.iter().position(|m| &m.key == key)
    }

    /// A marker no longer shown (another read, an undo, a remove) is let go: its map page
    /// closes, and a move of it ends.
    fn let_go_of_gone(&mut self, h: &Highlights) {
        if self.selected.is_some() && self.selected_index(h).is_none() {
            self.selected = None;
            self.map_open = false;
        }
        if let MapMode::Move { key } = &self.mode {
            if !h.markers.iter().any(|m| &m.key == key) {
                self.mode = MapMode::View;
                self.picked = None;
            }
        }
    }

    /// Opens the marking map (see `open_mark_at` for where).
    fn start_mark(&mut self) {
        self.mode = MapMode::Mark;
        self.picked = None;
        self.place_query.clear();
        self.clear_notes();
        // Placed on the next `open_mark_at`.
        self.map_placed = false;
    }

    /// Puts a marking map just opened where it opens: where it last looked (`map_at`),
    /// else at the tile last marked this run, else Lumbridge.
    fn open_mark_at(&mut self, map_at: Option<(i32, i32, u8)>) {
        if self.mode != MapMode::Mark || self.map_placed {
            return;
        }
        let (x, y, plane) = map_at.or(self.last_marked).unwrap_or(LUMBRIDGE);
        self.map.centre = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
        self.map.plane = plane.min(FLOORS as u8 - 1);
        self.map_placed = true;
    }

    /// Closes the marking map, keeping where it looked (see `take_looked`).
    fn leave_mark(&mut self) {
        if self.mode == MapMode::Mark {
            let c = self.map.centre;
            self.looked = Some((c.x.floor() as i32, c.y.floor() as i32, self.map.plane));
            // Back to the marker shown before, if one was.
            self.map_placed = false;
        }
        self.mode = MapMode::View;
        self.picked = None;
        self.place_query.clear();
        self.clear_notes();
    }

    /// Ends a mark or a move under way.
    fn leave_mode(&mut self) {
        match self.mode {
            MapMode::Mark => self.leave_mark(),
            MapMode::Move { .. } => {
                self.mode = MapMode::View;
                self.picked = None;
                self.clear_notes();
            }
            MapMode::View => {}
        }
    }

    /// Makes `act` in `session`; a refusal is kept to be shown, with the session's why.
    fn apply(&mut self, session: &mut Session, act: Act) {
        let done = match &act {
            Act::Tag(name, options) => session.tag_all(name, options),
            Act::Untag(key) => session.untag(key),
            Act::Mark(t, plane) => session.mark_tile(t.x, t.y, *plane),
            Act::Unmark(key) => session.unmark(key),
            Act::Move(key, t, plane) => session.move_marker(key, t.x, t.y, *plane),
        };
        match done {
            Err(e) => self.error = Some(e),
            Ok(false) => {}
            Ok(true) => {
                self.error = None;
                match act {
                    Act::Mark(t, plane) => {
                        self.last_marked = Some((t.x, t.y, plane));
                        self.picked = None;
                    }
                    Act::Unmark(key) if self.selected.as_ref() == Some(&key) => {
                        self.selected = None;
                        self.map_open = false;
                    }
                    Act::Move(_, t, plane) => {
                        self.mode = MapMode::View;
                        self.picked = None;
                        // The marker is known by its new line now.
                        if let HighlightsRead::Read(h) = &*session.highlights() {
                            self.selected = h.markers.iter().find(|m| (m.x, m.y, m.plane) == (t.x, t.y, plane)).map(|m| m.key.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Tag all's dialog, while it is open: the NPCs the game menus know whose name (as
    /// shown, without markup) holds what is typed, each with its options; a tick on those
    /// tagged already (the same name and options), where a tap does nothing. A tap on
    /// another tags it; the dialog stays open.
    fn tag_dialog(&mut self, ctx: &egui::Context, h: &Highlights, menus: Option<&Arc<MenuIndex>>) -> Option<Act> {
        if !self.add.is_open() {
            return None;
        }
        let tags = menus.and_then(|m| m.npc_tags()).unwrap_or(&[]);
        let same = |was: &Option<Weak<MenuIndex>>| match (was, menus) {
            (Some(w), Some(m)) => std::ptr::eq(w.as_ptr(), Arc::as_ptr(m)),
            (None, None) => true,
            _ => false,
        };
        if self.choices.as_ref().is_none_or(|(was, _)| !same(was)) {
            self.choices = Some((menus.map(Arc::downgrade), tag_choices(tags)));
        }
        let choices = self.choices.as_ref().map_or(&[][..], |(_, c)| c.as_slice());
        let found = matching(choices, self.add.query());
        let (found, cut) = picker::first_matches(&found);
        let picks: Vec<usize> = found.iter().map(|c| c.tag).collect();
        let rows: Vec<AddRow> = found
            .iter()
            .map(|c| {
                let t = &tags[c.tag];
                let ticked = h.tags.iter().any(|x| same_tag(x, &t.name, &t.options));
                AddRow { label: c.shown.clone(), id: None, icon: None, ticked, note: None, detail: Some(options_line(&t.options)) }
            })
            .collect();
        let mut act = None;
        for e in self.add.show(ctx, &rows, cut, &mut |_| None) {
            if let AddEvent::Tapped(i) = e {
                if rows.get(i).is_some_and(|r| !r.ticked) {
                    let t = &tags[picks[i]];
                    act = Some(Act::Tag(t.name.clone(), t.options.clone()));
                }
            }
        }
        act
    }

    /// The tabs, the search and the list.
    #[allow(clippy::too_many_arguments)]
    fn list(&mut self, ui: &mut Ui, read: &Arc<HighlightsRead>, h: &Highlights, places: &mut PlaceCache, menus: Option<&Arc<MenuIndex>>, labels: Option<&Arc<LabelIndex>>, editable: bool, mut entering: bool) -> ListOut {
        let margin = Margin { left: theme::SCREEN_GUTTER as i8, right: theme::SCREEN_GUTTER as i8, top: theme::SPACE_S as i8, bottom: 0 };
        let sides = Margin { top: 0, ..margin };
        let counts = [format!("{TAGS_TAB} \u{b7} {}", h.tags.len()), format!("{MARKERS_TAB} \u{b7} {}", h.markers.len())];
        layout::readable(ui, READABLE_W, |ui| {
            Frame::new().inner_margin(margin).show(ui, |ui| {
                let tabs = [(Tab::Tags, counts[0].as_str()), (Tab::Markers, counts[1].as_str())];
                if widgets::underline_tabs_named(ui, &mut self.tab, &tabs, str::to_owned) {
                    // A selection on the other tab would take Back unseen; so would a mark.
                    self.filter.clear();
                    self.leave_mode();
                    self.selected = None;
                    self.clear_notes();
                    entering = true;
                    self.built_on_entry = menus.is_some();
                }
                // Grouped (after a tab switch, as on entry) before the line about place
                // names is drawn, which says how this frame's places were made.
                places.places(read, labels, entering);
                ui.add_space(theme::SPACE_S);
                let hint = match self.tab {
                    Tab::Tags => "Search NPC highlights",
                    Tab::Markers => SEARCH_PLACES,
                };
                let r = text_input::field(ui, "highlights-search", &mut self.filter, hint, ui.available_width());
                if std::mem::take(&mut self.focus_search) {
                    r.request_focus();
                }
                unreadable_line(ui, self.tab, h);
                if let Some(text) = not_shown_line(self.tab, h) {
                    ui.label(RichText::new(text).color(theme::WARNING));
                }
                // As the places shown were grouped (the labels there on entry).
                if self.tab == Tab::Markers && !places.grouped_with_labels() && !h.markers.is_empty() {
                    widgets::muted(ui, if self.built_on_entry { NO_LABELS } else { BUILD_MENUS });
                }
                // Tag all needs the NPCs' names from the game menus.
                if self.tab == Tab::Tags && editable {
                    match menus {
                        None => widgets::muted(ui, TAGS_BUILD_MENUS),
                        Some(m) if m.npc_tags().is_none() => widgets::muted(ui, TAGS_REFRESH_MENUS),
                        Some(_) => {}
                    }
                }
                ui.add_space(theme::SPACE_XS);
            })
        });
        let ps = places.places(read, labels, entering);
        let needle = self.filter.trim().to_lowercase();
        let mut rows = Vec::new();
        match self.tab {
            Tab::Tags => rows.extend((0..h.tags.len()).filter(|&i| needle.is_empty() || strip_markup(&h.tags[i].name).to_lowercase().contains(&needle)).map(Row::Tag)),
            Tab::Markers => {
                for (p, place) in ps.iter().enumerate() {
                    if needle.is_empty() || place.name.to_lowercase().contains(&needle) {
                        rows.push(Row::Place(p));
                        rows.extend(place.markers.iter().map(|&m| Row::Marker(m)));
                    }
                }
            }
        }
        let empty = rows.is_empty();
        let kept: Vec<usize> = (0..h.kept.len()).filter(|&i| kept_on(self.tab, &h.kept[i].file)).collect();
        // Under the NPC list the ground items' line and the kept files' heading share a
        // row, so no blank row parts them.
        match (self.tab, kept.is_empty()) {
            (Tab::Tags, true) => rows.push(Row::GroundLine),
            (Tab::Tags, false) => rows.push(Row::GroundAndKeptHead),
            (Tab::Markers, false) => rows.push(Row::KeptHead),
            (Tab::Markers, true) => {}
        }
        if !kept.is_empty() {
            rows.extend(kept.into_iter().map(Row::Kept));
        }
        if empty {
            layout::readable(ui, READABLE_W, |ui| Frame::new().inner_margin(sides).show(ui, |ui| empty_state(ui, self.tab, &self.filter, h)));
        }
        let tab = self.tab;
        // Rows keep their ids by what they show (their key), not by where they are.
        let id = |key: &str| egui::Id::unique(("hl-row", tab, key));
        let row_h = row_height(ui);
        let mut out = ListOut::default();
        let selected = self.selected.as_deref();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
            layout::readable(ui, READABLE_W, |ui| {
                Frame::new().inner_margin(sides).show(ui, |ui| {
                    for &row in &rows[range] {
                        match row {
                            Row::Tag(i) => {
                                let t = &h.tags[i];
                                let look = RowLook { ink: theme::TEXT, tap: false, selected: false, remove: editable.then_some(UNTAG) };
                                // Shown without the game's markup, as Tag all lists it.
                                let r = two_line_row(ui, id(&t.key), row_h, &strip_markup(&t.name), &options_line(&t.options), look);
                                if r.removed {
                                    out.act = Some(Act::Untag(t.key.clone()));
                                }
                            }
                            Row::Place(p) => place_heading(ui, row_h, &ps[p].name, ps[p].markers.len()),
                            Row::Marker(m) => {
                                let mk = &h.markers[m];
                                let pos = format!("{}, {}", mk.x, mk.y);
                                let look = RowLook { ink: theme::TEXT, tap: true, selected: selected == Some(mk.key.as_str()), remove: editable.then_some(REMOVE) };
                                let r = two_line_row(ui, id(&mk.key), row_h, &pos, &floor_name(mk.plane), look);
                                if r.tapped {
                                    out.tapped = Some(mk.key.clone());
                                }
                                if r.removed {
                                    out.act = Some(Act::Unmark(mk.key.clone()));
                                }
                            }
                            Row::GroundLine => ground_line(ui, row_h),
                            Row::KeptHead => kept_heading(ui, row_h),
                            Row::GroundAndKeptHead => {
                                let top = (row_h / 2.0).round();
                                ground_line(ui, top);
                                kept_heading(ui, row_h - top);
                            }
                            Row::Kept(k) => {
                                let kept = &h.kept[k];
                                // Kept as it is: muted, and never removable.
                                let look = RowLook { ink: theme::MUTED, tap: false, selected: false, remove: None };
                                two_line_row(ui, egui::Id::unique(("hl-kept", tab, k)), row_h, &kept.file, &kept_why(&kept.why), look);
                            }
                        }
                    }
                })
            });
        });
        out
    }

    /// The map, with its title (the place; the marker's position and floor below, or
    /// "moving 2934, 3282"; "Mark a tile" and the place search while marking), the floor
    /// switch, its bar (Move… and Remove for the marker selected; Done and "Mark x, y"
    /// while marking; Cancel and "Move to x, y" while moving) and, as a page (`page`), a
    /// way back: of the marker selected, else of the first place, else the hint to pick
    /// one. Returns the edit asked for.
    #[allow(clippy::too_many_arguments)]
    fn map_pane(&mut self, ui: &mut Ui, room: &Room, tiles: &mut DrawnMap, h: &Highlights, places: &[Place], labels: Option<&Arc<LabelIndex>>, editable: bool, page: bool) -> Option<Act> {
        let selected = self.selected_index(h);
        let moving = match &self.mode {
            MapMode::Move { key } => h.markers.iter().position(|m| &m.key == key),
            _ => None,
        };
        let subject = moving.or(selected).or_else(|| places.first().and_then(|p| p.markers.first().copied()));
        let margin = Margin { left: theme::SCREEN_GUTTER as i8, right: theme::SCREEN_GUTTER as i8, top: theme::SPACE_S as i8, bottom: theme::SPACE_S as i8 };
        let marking = self.mode == MapMode::Mark;
        if subject.is_none() && !marking {
            Frame::new().inner_margin(margin).show(ui, |ui| widgets::muted(ui, MAP_HINT));
            return None;
        }
        let mut act = None;
        // The bar first: the map takes the room left above it.
        if marking || moving.is_some() || selected.is_some() {
            let add = |ui: &mut Ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    self.error_line(ui);
                    act = self.map_bar(ui, h, selected, moving, editable);
                });
            };
            if page {
                let room = Room { top_slot: None, ..room.clone() };
                widgets::action_bar(ui, &room, "hl-map-bar", add);
            } else {
                let bar = egui::Panel::bottom("hl-map-bar")
                    .frame(Frame::new().fill(theme::BAR).inner_margin(Margin::symmetric(theme::SPACE_M as i8, theme::SPACE_S as i8)))
                    .resizable(false)
                    .show(ui, |ui| ui.horizontal(add));
                // The toasts stay above it, off its buttons.
                widgets::claim_bottom(ui.ctx(), bar.response.rect.top());
            }
        } else if page {
            session_bar::job_strip(ui, room);
        }
        let place = subject.and_then(|m| places.iter().find(|p| p.markers.contains(&m)));
        let mut back = false;
        Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.horizontal(|ui| {
                if page && widgets::back_button(ui, BACK_TO_LIST).clicked() {
                    back = true;
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let title = if marking { MARK_TITLE } else { place.map_or("", |p| p.name.as_str()) };
                    ui.add(egui::Label::new(RichText::new(title).text_style(TextStyle::Body).color(theme::HEADING)).truncate());
                    let sub = match (marking, moving, selected) {
                        (true, ..) => String::new(),
                        (false, Some(m), _) => format!("moving {}, {}", h.markers[m].x, h.markers[m].y),
                        (false, None, Some(s)) => {
                            let mk = &h.markers[s];
                            format!("{}, {} \u{b7} {}", mk.x, mk.y, floor_name(mk.plane))
                        }
                        (false, None, None) => place.map_or_else(String::new, |p| count_label(p.markers.len(), "tile")),
                    };
                    if !sub.is_empty() {
                        ui.label(RichText::new(sub).text_style(TextStyle::Small).color(theme::MUTED));
                    }
                });
            });
            if marking {
                if let Some(labels) = labels {
                    ui.add_space(theme::SPACE_S);
                    self.place_search(ui, labels);
                }
            }
            ui.add_space(theme::SPACE_S);
            let mut counts = [0; FLOORS];
            let mut count = |m: &TileMarker| counts[usize::from(m.plane).min(FLOORS - 1)] += 1;
            if marking {
                // While marking, the markers about the middle of the map.
                let c = self.map.centre;
                h.markers.iter().filter(|m| (m.x as f32 - c.x).abs() <= 64.0 && (m.y as f32 - c.y).abs() <= 64.0).for_each(&mut count);
            } else {
                place.map_or(&[][..], |p| p.markers.as_slice()).iter().for_each(|&i| count(&h.markers[i]));
            }
            // A tile picked is of the floor it was picked on: another floor lets it go.
            if map::floors(ui, &mut self.map.plane, counts) {
                self.picked = None;
            }
        });
        let marks = MapMarks { markers: &h.markers, selected: selected.filter(|_| self.mode == MapMode::View), picked: self.picked.filter(|_| self.mode != MapMode::View), ghost: moving };
        let out = map::map(ui, &mut self.map, tiles, &marks);
        // A tap picks a tile while marking or moving; it never marks or removes one.
        if let Some(t) = out.tapped.filter(|_| self.mode != MapMode::View && editable) {
            self.picked = Some(t);
            self.clear_notes();
        }
        if back {
            self.clear_notes();
            if self.mode == MapMode::View {
                self.map_open = false;
            } else {
                self.leave_mode();
                // The marking page goes back to the list; the move to the marker.
                self.map_open = self.map_open && self.selected.is_some();
            }
        }
        act
    }

    /// The map's bar: what can be done with the marker selected, or the tile picked.
    fn map_bar(&mut self, ui: &mut Ui, h: &Highlights, selected: Option<usize>, moving: Option<usize>, editable: bool) -> Option<Act> {
        let plane = self.map.plane;
        let marked = |t: Tile| h.markers.iter().any(|m| (m.x, m.y, m.plane) == (t.x, t.y, plane));
        let mut act = None;
        match (&self.mode, moving, selected) {
            (MapMode::Mark, ..) => {
                // Always one line of one height, so neither the buttons nor the map move
                // under a finger as a tile is picked or marked.
                if !self.snack_line(ui) {
                    let text = match self.picked {
                        None => pick_hint(),
                        Some(t) if marked(t) => marked_already(t),
                        Some(t) => picked_line(t, plane),
                    };
                    bar_text(ui, self.line_height(ui), &text);
                }
                let commit = self.picked.filter(|&t| editable && !marked(t));
                let text = self.picked.map_or_else(|| MARK_NONE.to_owned(), mark_label);
                let (left, right) = two_buttons(ui, DONE, &text, commit.is_some());
                if left {
                    self.leave_mark();
                    self.map_open = self.map_open && self.selected.is_some();
                }
                if let (true, Some(t)) = (right, commit) {
                    act = Some(Act::Mark(t, plane));
                }
            }
            (MapMode::Move { key }, Some(m), _) => {
                let key = key.clone();
                bar_text(ui, self.line_height(ui), &move_hint());
                let mk = &h.markers[m];
                let commit = self.picked.filter(|&t| editable && !marked(t) && (t.x, t.y, plane) != (mk.x, mk.y, mk.plane));
                let text = self.picked.map_or_else(|| MOVE_NONE.to_owned(), move_label);
                let (left, right) = two_buttons(ui, CANCEL, &text, commit.is_some());
                if left {
                    self.leave_mode();
                }
                if let (true, Some(t)) = (right, commit) {
                    act = Some(Act::Move(key, t, plane));
                }
            }
            (_, _, Some(s)) => {
                let key = h.markers[s].key.clone();
                // The line a move's Undo takes, kept while there is none (as while moving),
                // so the map stays where it was across Move…, the move and its Undo.
                if !self.snack_line(ui) {
                    bar_line(ui, self.line_height(ui), 0.0, |_| {});
                }
                let mut pressed = (false, false);
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        pressed.0 = widgets::button(ui, MOVE).clicked();
                        pressed.1 = widgets::button(ui, REMOVE).clicked();
                    });
                });
                if pressed.0 {
                    self.mode = MapMode::Move { key: key.clone() };
                    self.picked = None;
                    self.clear_notes();
                }
                if pressed.1 {
                    act = Some(Act::Unmark(key));
                }
            }
            _ => {}
        }
        act
    }

    /// The tallest text the map bar's line may show in this mode (a long one wraps on a
    /// narrow phone): while marking, the hint or the tile picked; else the move's hint
    /// (the marker's bar and the move's are one height).
    fn line_height(&self, ui: &Ui) -> f32 {
        let far = Tile { x: 9999, y: 9999 };
        let texts = match self.mode {
            MapMode::Mark => vec![pick_hint(), marked_already(far), picked_line(far, FLOORS as u8 - 1)],
            _ => vec![move_hint()],
        };
        texts.iter().map(|t| muted_height(ui, t)).fold(0.0, f32::max)
    }

    /// The Undo of the edit just made, as one line of the bar ("Marked tile 3224, 3219"
    /// and its Undo button), if there is one; whether it was drawn.
    fn snack_line(&mut self, ui: &mut Ui) -> bool {
        let Some((text, action)) = &self.snack else { return false };
        let mut pressed = false;
        // The Undo at the right, the text in the rest of the line (cut short if need be).
        let at_least = self.line_height(ui);
        bar_line(ui, at_least, widgets::button_height(ui), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = widgets::button(ui, UNDO);
                // Read out with what it undoes, as a toast's Undo is.
                r.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{UNDO} {text}")));
                pressed = r.clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT)).truncate());
                });
            });
        });
        if pressed {
            self.undo = Some(action.clone());
            self.snack = None;
        }
        true
    }

    /// The marking map's place search: the game's map labels holding what is typed; a
    /// tapped one centres the map on it, on its floor.
    fn place_search(&mut self, ui: &mut Ui, labels: &LabelIndex) {
        text_input::field(ui, "hl-place-search", &mut self.place_query, SEARCH_PLACES, ui.available_width());
        let found = labels.search(&self.place_query, PLACE_RESULTS);
        let mut go = None;
        for l in found {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), widgets::row_min()), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &l.name));
            if resp.hovered() {
                ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER_FILL);
            }
            widgets::focus_ring(ui, &resp, rect);
            let g = ui.painter().layout_no_wrap(l.name.clone(), TextStyle::Body.resolve(ui.style()), theme::TEXT);
            ui.painter().with_clip_rect(rect).galley(egui::pos2(rect.left() + theme::SPACE_S, rect.center().y - g.size().y / 2.0), g, theme::TEXT);
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, theme::BORDER));
            if resp.clicked() {
                go = Some((l.x, l.y, l.plane));
            }
        }
        if let Some((x, y, plane)) = go {
            self.map.centre = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
            self.map.plane = plane.min(FLOORS as u8 - 1);
            self.place_query.clear();
            self.picked = None;
        }
    }
}

/// One line of the map's bar over its buttons (the hint, the tile picked, or the Undo of
/// the edit just made): at least a button's height and `at_least` (the tallest text that
/// may take its place), what `add` puts there (`content_h` tall) centred in it, so the
/// bar (and the map above it) keeps its height as one takes another's place.
fn bar_line(ui: &mut Ui, at_least: f32, content_h: f32, add: impl FnOnce(&mut Ui)) {
    let h = widgets::button_height(ui).max(at_least);
    let w = ui.available_width();
    ui.allocate_ui_with_layout(vec2(w, h), Layout::top_down(Align::Min), |ui| {
        ui.set_min_size(vec2(w, h));
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(((h - content_h) / 2.0).max(0.0));
        add(ui);
    });
}

/// [`bar_line`] of a muted `text`, wrapped.
fn bar_text(ui: &mut Ui, at_least: f32, text: &str) {
    let h = muted_height(ui, text);
    bar_line(ui, at_least, h, |ui| widgets::muted(ui, text));
}

/// How tall `text` is as a muted line (`widgets::muted`) wrapped in the width there is.
fn muted_height(ui: &Ui, text: &str) -> f32 {
    let font = TextStyle::Small.resolve(ui.style());
    ui.painter().layout(text.to_owned(), font, theme::MUTED, ui.available_width()).size().y
}

/// A plain button (`left`) and the primary one (`right`, enabled when `enabled`) taking
/// the rest of the row; returns which were pressed.
fn two_buttons(ui: &mut Ui, left: &str, right: &str, enabled: bool) -> (bool, bool) {
    let mut pressed = (false, false);
    ui.horizontal(|ui| {
        pressed.0 = widgets::button(ui, left).clicked();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(enabled, |ui| pressed.1 = widgets::primary_button(ui, right).clicked());
        });
    });
    pressed
}

/// The files of `tab`'s own list that are there but can't be read (not JSON, too large),
/// with why: never taken for none.
fn unreadable_files(tab: Tab, h: &Highlights) -> Vec<(&str, String)> {
    h.kept
        .iter()
        .filter(|k| matches!(k.why, KeptWhy::Unparsable(_) | KeptWhy::TooLarge))
        .filter(|k| match tab {
            Tab::Tags => k.file == GROUPS_FILE,
            Tab::Markers => region_of(&k.file).is_some(),
        })
        .map(|k| (k.file.as_str(), kept_why(&k.why)))
        .collect()
}

/// That `tab`'s own file (or some of them) can't be read, and why, if so.
fn unreadable_line(ui: &mut Ui, tab: Tab, h: &Highlights) {
    let bad = unreadable_files(tab, h);
    if bad.is_empty() {
        return;
    }
    let head = match tab {
        Tab::Tags => TAGS_UNREADABLE,
        Tab::Markers => MARKERS_UNREADABLE,
    };
    ui.label(RichText::new(head).color(theme::DANGER));
    let why = match bad.as_slice() {
        [(file, why)] => format!("{file}: {why}"),
        _ => format!("{}, each listed below with why.", count_label(bad.len(), "file")),
    };
    widgets::muted(ui, why);
}

/// "3 lines", "an entry", "1 line and 2 entries": `lines` lines (each a `line`) and
/// `entries` values that aren't lists (each an `entry`, a noun ending in "entry").
fn lines_and_entries(lines: usize, entries: usize, line: &str, entry: &str) -> String {
    let mut parts = Vec::new();
    if lines > 0 {
        parts.push(count_label(lines, line));
    }
    match entries {
        0 => {}
        1 => parts.push(format!("{} {entry}", if entry.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" })),
        // "entry" -> "entries" (count_label adds the s).
        n => parts.push(count_label(n, entry.strip_suffix('y').map_or(entry.to_string(), |e| format!("{e}ie")).as_str())),
    }
    parts.join(" and ")
}

/// What of `tab`'s own files this version can't show (kept as it is), as a warning line,
/// if anything: never taken for nothing there.
fn not_shown_line(tab: Tab, h: &Highlights) -> Option<String> {
    let (mut lines, mut entries) = (0, 0);
    for k in &h.kept {
        let own = match tab {
            Tab::Tags => k.file == GROUPS_FILE,
            Tab::Markers => region_of(&k.file).is_some(),
        };
        if let (true, KeptWhy::OtherLines { lines: l, entries: e }) = (own, &k.why) {
            lines += l;
            entries += e;
        }
    }
    if lines + entries == 0 {
        return None;
    }
    let one = lines + entries == 1;
    Some(match tab {
        Tab::Tags => {
            let kept = if one { "it's kept as it is" } else { "they're kept as they are" };
            format!("{GROUPS_FILE} has {} this version can't show; {kept}.", lines_and_entries(lines, entries, "line", "entry"))
        }
        Tab::Markers => {
            let entry = if lines == 0 { "tile marker entry" } else { "entry" };
            let what = lines_and_entries(lines, entries, "tile marker line", entry);
            let mut chars = what.chars();
            let what: String = chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars).collect();
            let kept = if one { "is kept as it is" } else { "are kept as they are" };
            format!("{what} this version can't show {kept}.")
        }
    })
}

/// Nothing in `tab`'s list shown: nothing there yet, or nothing matching the search
/// `filter` (whose text stays). Nothing there with its file unreadable, or with lines this
/// version can't show, is said above, so nothing more is said here.
fn empty_state(ui: &mut Ui, tab: Tab, filter: &str, h: &Highlights) {
    let typed = filter.trim();
    let (none, text) = match tab {
        Tab::Tags => (h.tags.is_empty(), format!("No NPC highlight matches \"{typed}\".")),
        Tab::Markers => (h.markers.is_empty(), format!("No place matches \"{typed}\".")),
    };
    if !none {
        ui.label(RichText::new(text).color(theme::MUTED));
        return;
    }
    if !unreadable_files(tab, h).is_empty() || not_shown_line(tab, h).is_some() {
        return;
    }
    let (none, how) = match tab {
        Tab::Tags => (NO_TAGS, NO_TAGS_HOW),
        Tab::Markers => (NO_MARKERS, NO_MARKERS_HOW),
    };
    ui.label(RichText::new(none).color(theme::TEXT));
    widgets::muted(ui, how);
}

/// Whether a kept `file` is listed under `tab`'s list: the NPC tags' file under NPC
/// highlights, a region's markers file under Tile markers, any other file under both.
fn kept_on(tab: Tab, file: &str) -> bool {
    let tags = file == GROUPS_FILE;
    let markers = region_of(file).is_some();
    match tab {
        Tab::Tags => !markers,
        Tab::Markers => !tags,
    }
}

/// Why a file or its lines are kept, as a row's second line.
fn kept_why(why: &KeptWhy) -> String {
    match why {
        KeptWhy::Unknown => "not a file the app reads".to_string(),
        KeptWhy::Unparsable(e) => format!("can't be read: {e}"),
        KeptWhy::TooLarge => "over 1 MiB, not read".to_string(),
        KeptWhy::OtherLines { lines, entries } => format!("{} not shown", lines_and_entries(*lines, *entries, "line", "entry")),
    }
}

/// Every row's height: two lines of text, never less than a list row's.
fn row_height(ui: &Ui) -> f32 {
    let lines = ui.text_style_height(&TextStyle::Body) + ui.text_style_height(&TextStyle::Small);
    (lines + 2.0 * theme::SPACE_S).max(widgets::row_min())
}

/// How a row of [`two_line_row`] looks and what it does.
#[derive(Debug, Clone, Copy)]
struct RowLook {
    /// The first line's colour.
    ink: egui::Color32,
    /// A tap is the row's action (it is read out as a button), else it is a label.
    tap: bool,
    /// It has the selected fill.
    selected: bool,
    /// A remove ✕ at its right end, and this word (Untag, Remove) in its hold menu and the
    /// ✕'s name.
    remove: Option<&'static str>,
}

/// What a row of [`two_line_row`] was asked this frame.
struct RowOut {
    tapped: bool,
    /// Its ✕, or its remove word in its hold menu.
    removed: bool,
}

/// A row of `main` (in `look.ink`) over `second` (muted, smaller), `id`; see [`RowLook`].
fn two_line_row(ui: &mut Ui, id: egui::Id, h: f32, main: &str, second: &str, look: RowLook) -> RowOut {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let sense = if look.tap || look.remove.is_some() { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    // A label's text is its value: read out with its second line. A button is its first,
    // its value the second.
    resp.widget_info(|| {
        if look.tap {
            let mut info = WidgetInfo::selected(Role::Button, true, look.selected, main);
            info.current_text_value = Some(second.to_owned());
            info
        } else {
            WidgetInfo::labeled(Role::Label, true, format!("{main}, {second}"))
        }
    });
    let mut out = RowOut { tapped: false, removed: false };
    if let Some(word) = look.remove {
        if widgets::choose_option(&resp, || vec![MenuEntry::new(word, Some(main))]) == Some(0) {
            out.removed = true;
        }
    }
    out.tapped = look.tap && widgets::tapped(&resp);
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let hovered = look.tap && resp.hovered();
    if look.selected {
        ui.painter().rect_filled(rect, theme::RADIUS, theme::SELECTED_FILL);
    } else if hovered {
        ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER_FILL);
    }
    let muted = theme::muted_on(look.selected || hovered);
    if look.tap {
        widgets::focus_ring(ui, &resp, rect);
    }
    let mut right = rect.right() - theme::SPACE_S;
    if let Some(word) = look.remove {
        let cross = ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), |ui| widgets::remove_cross(ui, &format!("{word} {main}")));
        right = cross.inner.rect.left() - theme::SPACE_S;
        out.removed |= cross.inner.clicked();
    }
    let clip = egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y));
    let painter = ui.painter().with_clip_rect(clip);
    let top = painter.layout_no_wrap(main.to_owned(), TextStyle::Body.resolve(ui.style()), look.ink);
    let below = painter.layout_no_wrap(second.to_owned(), TextStyle::Small.resolve(ui.style()), muted);
    let y = rect.center().y - (top.size().y + below.size().y) / 2.0;
    let x = rect.left() + theme::SPACE_S;
    let top_h = top.size().y;
    painter.galley(egui::pos2(x, y), top, look.ink);
    painter.galley(egui::pos2(x, y + top_h), below, muted);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, theme::BORDER));
    out
}

/// A place's heading: its name, then how many tiles are marked there, on the row's
/// bottom (over its markers).
fn place_heading(ui: &mut Ui, h: f32, name: &str, n: usize) {
    let tiles = count_label(n, "tile");
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, format!("{name}, {tiles}")));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let title = painter.layout_no_wrap(name.to_owned(), TextStyle::Body.resolve(ui.style()), theme::HEADING);
    let count = painter.layout_no_wrap(tiles, TextStyle::Small.resolve(ui.style()), theme::MUTED);
    // A little below the middle: nearer its markers than the place above.
    let base = rect.center().y + title.size().y / 2.0 + theme::SPACE_XS;
    let x = rect.left() + theme::SPACE_S;
    let title_w = title.size().x;
    painter.galley(egui::pos2(x, base - title.size().y), title, theme::HEADING);
    painter.galley(egui::pos2(x + title_w + theme::SPACE_S, base - count.size().y), count, theme::MUTED);
}

/// The heading over the kept files.
fn kept_heading(ui: &mut Ui, h: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, KEPT_HEAD));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let g = painter.layout_no_wrap(KEPT_HEAD.to_owned(), TextStyle::Small.resolve(ui.style()), theme::MUTED);
    painter.galley(egui::pos2(rect.left() + theme::SPACE_S, rect.bottom() - theme::SPACE_XS - g.size().y), g, theme::MUTED);
}

/// The muted line under the NPC list: the highlighted ground items are on Ground items.
fn ground_line(ui: &mut Ui, h: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, GROUND_LINE));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    // Wrapped to the row (a narrow phone), in as many lines as it has room for.
    let font = TextStyle::Small.resolve(ui.style());
    let line_h = ui.text_style_height(&TextStyle::Small);
    let mut job = egui::text::LayoutJob::simple(GROUND_LINE.to_owned(), font, theme::MUTED, (rect.width() - 2.0 * theme::SPACE_S).max(1.0));
    job.wrap.max_rows = (((h - theme::SPACE_S) / line_h).floor() as usize).max(1);
    let g = painter.layout_job(job);
    painter.galley(egui::pos2(rect.left() + theme::SPACE_S, rect.top() + theme::SPACE_S), g, theme::MUTED);
}
