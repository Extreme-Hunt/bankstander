//! The hidden and highlighted ground items as edits: the names the game hides on the
//! ground (tail kind 3 of `preferences2.dat`) and those it highlights (kind 4). A name is
//! in one list only: adding it to one takes it off the other. No UI; the Ground items
//! view draws them.

use osrs_formats::Prefs;

use crate::session::{Area, Session};

/// One of the two lists of ground item names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum List {
    #[default]
    Hidden,
    Highlighted,
}

impl List {
    /// Its name on screen: the tab, and in a move's toast.
    pub fn label(self) -> &'static str {
        match self {
            List::Hidden => "Hidden",
            List::Highlighted => "Highlighted",
        }
    }

    /// What a name in it is, in a sentence ("Gold ring is already hidden.").
    fn adjective(self) -> &'static str {
        match self {
            List::Hidden => "hidden",
            List::Highlighted => "highlighted",
        }
    }

    pub fn other(self) -> List {
        match self {
            List::Hidden => List::Highlighted,
            List::Highlighted => List::Hidden,
        }
    }

    pub fn names(self, p: &Prefs) -> &[String] {
        match self {
            List::Hidden => p.hidden_ground_items(),
            List::Highlighted => p.highlighted_ground_items(),
        }
    }

    /// For editing: adds the list's section when missing (see `Prefs::hidden_ground_items_mut`).
    fn names_mut(self, p: &mut Prefs) -> &mut Vec<String> {
        match self {
            List::Hidden => p.hidden_ground_items_mut(),
            List::Highlighted => p.highlighted_ground_items_mut(),
        }
    }
}

/// Adds `name` to `list` (hides or highlights it) and takes it, in any case, off the
/// other list. Refused if it is empty, already in `list` (in any case: see [`hidden_as`])
/// or has a character the game can't store (see `swaps_state::unencodable_note`); `p` is
/// left as it was then.
pub fn add_ground_item(p: &mut Prefs, list: List, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Type a name first.".into());
    }
    if let Some(n) = hidden_as(list.names(p), name) {
        return Err(format!("{n} is already {}.", list.adjective()));
    }
    if let Some(note) = crate::swaps_state::unencodable_note(name) {
        return Err(note);
    }
    // A fresh account has no section for the list yet; the first name adds it.
    let tail = p.tail.clone();
    list.names_mut(p).push(name.to_owned());
    if hidden_as(list.other().names(p), name).is_some() {
        let key = name.to_lowercase();
        list.other().names_mut(p).retain(|n| n.to_lowercase() != key);
    }
    // The file's own encoder decides what can be written.
    if let Err(e) = p.to_bytes() {
        p.tail = tail;
        return Err(format!("Not added: {e}"));
    }
    Ok(())
}

/// How `name` is spelled among the `hidden` names, if one of them is it in any case.
pub fn hidden_as<'a>(hidden: &'a [String], name: &str) -> Option<&'a str> {
    let key = name.to_lowercase();
    hidden.iter().find(|n| n.to_lowercase() == key).map(String::as_str)
}

/// Takes the name at `idx` off `list` (a position past the end does nothing).
pub fn remove_ground_item(p: &mut Prefs, list: List, idx: usize) {
    if idx < list.names(p).len() {
        list.names_mut(p).remove(idx);
    }
}

/// One change to a list of names.
pub(crate) enum Op {
    Add(List, String),
    Remove(List, usize),
}

/// Makes `op` through [`Session::commit`], on a copy of the prefs: only a change that
/// really changes the file is one. The Undo toast names what a remove took away, and
/// what an add moved from the other list. Returns whether the file changed, or why the
/// change was refused.
pub(crate) fn commit(session: &mut Session, op: &Op) -> Result<bool, String> {
    session.commit(Area::GroundItems, |p: &Prefs, trial: &mut Prefs| match op {
        Op::Add(list, name) => {
            add_ground_item(trial, *list, name)?;
            let moved = hidden_as(list.other().names(p), name).is_some();
            Ok(moved.then(|| format!("Moved \"{name}\" from {} to {}", list.other().label(), list.label())))
        }
        Op::Remove(list, i) => {
            remove_ground_item(trial, *list, *i);
            Ok(list.names(p).get(*i).map(|n| format!("Removed \"{n}\"")))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs() -> Prefs {
        Prefs::parse(include_bytes!("../../osrs-formats/tests/fixtures/prefs_u0.dat")).unwrap()
    }

    #[test]
    fn add_rejects_duplicate() {
        let mut p = prefs();
        let before = p.clone();
        let e = add_ground_item(&mut p, List::Hidden, "Gold ring").unwrap_err();
        assert!(e.contains("already"), "{e}");
        assert_eq!(p, before, "refused: unchanged");
        assert!(add_ground_item(&mut p, List::Hidden, "").is_err());
    }

    /// A name hidden in another case is a duplicate; the refusal names the spelling
    /// already hidden.
    #[test]
    fn duplicates_ignore_case() {
        let mut p = prefs();
        let before = p.clone();
        assert_eq!(p.hidden_ground_items()[0], "Gold ring");
        assert_eq!(add_ground_item(&mut p, List::Hidden, "gold ring"), Err("Gold ring is already hidden.".to_owned()));
        assert_eq!(add_ground_item(&mut p, List::Hidden, "GOLD RING"), Err("Gold ring is already hidden.".to_owned()));
        assert_eq!(p, before, "refused: unchanged");
        add_ground_item(&mut p, List::Hidden, "*Ranarr*").unwrap();
        assert_eq!(add_ground_item(&mut p, List::Hidden, "*ranarr*"), Err("*Ranarr* is already hidden.".to_owned()));
    }

    #[test]
    fn add_rejects_unencodable() {
        let mut p = prefs();
        let before = p.clone();
        let e = add_ground_item(&mut p, List::Hidden, "Bone \u{1f356}").unwrap_err();
        assert_eq!(Some(e), crate::swaps_state::unencodable_note("Bone \u{1f356}"), "the same words as Swaps");
        assert!(add_ground_item(&mut p, List::Hidden, "a\0b").is_err());
        for name in ["Bones\nx", "Bones\tx"] {
            assert_eq!(add_ground_item(&mut p, List::Hidden, name), Err(crate::swaps_state::CONTROL_NOTE.to_owned()), "{name:?}");
        }
        assert_eq!(p, before, "refused: unchanged");
        assert!(add_ground_item(&mut p, List::Hidden, "Caf\u{e9} *").is_ok(), "cp1252 letters and wildcards are fine");
        assert_eq!(Prefs::parse(&p.to_bytes().unwrap()).unwrap().hidden_ground_items().last().unwrap(), "Caf\u{e9} *");
    }

    /// A fresh account: one record and a tail with no sections.
    fn fresh() -> Prefs {
        let mut b = vec![5, 0, 1, 0x02, 0x34, 2];
        b.extend_from_slice(b"Alt\0\0\0");
        Prefs::parse(&b).unwrap()
    }

    #[test]
    fn first_item_on_fresh_file() {
        let mut p = fresh();
        let before = p.clone();
        remove_ground_item(&mut p, List::Hidden, 0);
        assert!(add_ground_item(&mut p, List::Hidden, "Bone \u{1f356}").is_err());
        assert_eq!(p, before, "nothing to remove, refused add: no section added");
        add_ground_item(&mut p, List::Hidden, "Bones").unwrap();
        let again = Prefs::parse(&p.to_bytes().unwrap()).unwrap();
        assert_eq!(again.hidden_ground_items(), ["Bones".to_string()]);
        assert_eq!(again.records, before.records);
    }

    #[test]
    fn remove_then_roundtrip_count() {
        let mut p = prefs();
        assert_eq!(p.hidden_ground_items().len(), 96);
        let gone = p.hidden_ground_items()[3].clone();
        remove_ground_item(&mut p, List::Hidden, 3);
        remove_ground_item(&mut p, List::Hidden, 999); // out of range: nothing
        let again = Prefs::parse(&p.to_bytes().unwrap()).unwrap();
        assert_eq!(again.hidden_ground_items().len(), 95);
        assert!(!again.hidden_ground_items().contains(&gone));
        let orig = prefs();
        assert_eq!((again.records, again.tail.len()), (orig.records, orig.tail.len()));
    }

    // ---- Highlighted: the twins of the hidden tests, and one list per name ----------

    /// `fresh` with "Bones" hidden and "Coins" highlighted.
    fn both() -> Prefs {
        let mut p = fresh();
        add_ground_item(&mut p, List::Hidden, "Bones").unwrap();
        add_ground_item(&mut p, List::Highlighted, "Coins").unwrap();
        p
    }

    #[test]
    fn highlight_rejects_duplicate_empty_and_unencodable() {
        let mut p = both();
        let before = p.clone();
        assert_eq!(add_ground_item(&mut p, List::Highlighted, "COINS"), Err("Coins is already highlighted.".to_owned()));
        assert_eq!(add_ground_item(&mut p, List::Highlighted, ""), Err("Type a name first.".to_owned()));
        let e = add_ground_item(&mut p, List::Highlighted, "Bone \u{1f356}").unwrap_err();
        assert_eq!(Some(e), crate::swaps_state::unencodable_note("Bone \u{1f356}"));
        assert!(add_ground_item(&mut p, List::Highlighted, "a\0b").is_err());
        assert_eq!(p, before, "refused: unchanged");
    }

    #[test]
    fn first_highlight_on_fresh_file() {
        let mut p = fresh();
        let before = p.clone();
        remove_ground_item(&mut p, List::Highlighted, 0);
        assert!(add_ground_item(&mut p, List::Highlighted, "Bone \u{1f356}").is_err());
        assert_eq!(p, before, "nothing to remove, refused add: no section added");
        add_ground_item(&mut p, List::Highlighted, "Ranarr seed").unwrap();
        let again = Prefs::parse(&p.to_bytes().unwrap()).unwrap();
        assert_eq!(again.highlighted_ground_items(), ["Ranarr seed".to_string()]);
        assert!(again.hidden_ground_items().is_empty());
        assert_eq!(again.records, before.records);
    }

    #[test]
    fn unhighlight_then_roundtrip() {
        let mut p = both();
        add_ground_item(&mut p, List::Highlighted, "Ashes").unwrap();
        remove_ground_item(&mut p, List::Highlighted, 0);
        remove_ground_item(&mut p, List::Highlighted, 999); // out of range: nothing
        let again = Prefs::parse(&p.to_bytes().unwrap()).unwrap();
        assert_eq!(again.highlighted_ground_items(), ["Ashes".to_string()]);
        assert_eq!(again.hidden_ground_items(), ["Bones".to_string()], "the hidden list untouched");
    }

    /// Highlighting a hidden name (any case) takes it off the hidden list, and hiding a
    /// highlighted one the reverse: a name is in one list only.
    #[test]
    fn a_name_moves_between_the_lists() {
        let mut p = both();
        add_ground_item(&mut p, List::Highlighted, "bones").unwrap();
        assert!(p.hidden_ground_items().is_empty());
        assert_eq!(p.highlighted_ground_items(), ["Coins", "bones"].map(String::from));
        add_ground_item(&mut p, List::Hidden, "Coins").unwrap();
        assert_eq!(p.hidden_ground_items(), ["Coins".to_string()]);
        assert_eq!(p.highlighted_ground_items(), ["bones".to_string()]);
        // A refused add moves nothing.
        let before = p.clone();
        assert!(add_ground_item(&mut p, List::Hidden, "coins").is_err());
        assert_eq!(p, before);
    }

    /// The Undo toast of each change: a remove names what went, an add that moves a name
    /// says so; a plain add says nothing.
    #[test]
    fn commit_describes_each_change() {
        let mut s = crate::test_support::session_with(&[(osrs_sync::FileKind::Preferences2, crate::test_support::PREFS)]);
        let text = |s: &mut Session| s.take_snack().map(|n| n.text);
        assert_eq!(commit(&mut s, &Op::Add(List::Highlighted, "Zz new".into())), Ok(true));
        assert_eq!(text(&mut s), None);
        assert_eq!(commit(&mut s, &Op::Add(List::Highlighted, "gold RING".into())), Ok(true));
        assert_eq!(text(&mut s).as_deref(), Some("Moved \"gold RING\" from Hidden to Highlighted"));
        assert!(!s.prefs().ok().unwrap().hidden_ground_items().iter().any(|n| n == "Gold ring"));
        assert_eq!(commit(&mut s, &Op::Add(List::Hidden, "Zz new".into())), Ok(true));
        assert_eq!(text(&mut s).as_deref(), Some("Moved \"Zz new\" from Highlighted to Hidden"));
        assert_eq!(commit(&mut s, &Op::Remove(List::Highlighted, 0)), Ok(true));
        assert_eq!(text(&mut s).as_deref(), Some("Removed \"gold RING\""));
        assert_eq!(commit(&mut s, &Op::Add(List::Highlighted, "".into())), Err("Type a name first.".to_owned()));
        assert_eq!(commit(&mut s, &Op::Remove(List::Highlighted, 0)), Ok(false), "nothing left to remove");
    }
}
