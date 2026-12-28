//! `apply_edits` against serde on random files: every key but "6" equal and in the same
//! order, "6" the list as read minus the removed lines plus the new adds appended, a byte
//! order mark kept. Seeded, so a failure repeats; `OSRS_EDIT_CASES=<n>` runs more.

use osrs_formats::{apply_edits, LineEdit};
use osrs_mutate::Rng;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

/// A top-level object's members in text order.
struct Ordered(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Ordered, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = m.next_entry()? {
                    out.push(entry);
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V)
    }
}

fn parse(data: &[u8]) -> Vec<(String, Value)> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    serde_json::from_slice::<Ordered>(data).expect("valid JSON").0
}

const BOM: &str = "\u{feff}";
const GROUPS: &str = "groups_hl.json";

fn pick<'a, T>(rng: &mut Rng, of: &'a [T]) -> &'a T {
    &of[rng.below(of.len())]
}

fn space(rng: &mut Rng) -> &'static str {
    pick(rng, &["", "", " ", "\t", "\n", "\r\n", "  ", "\r\n  "])
}

/// `s` as a JSON string, each character written raw or escaped at random.
fn encode(rng: &mut Rng, s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        let escape = rng.below(3) == 0;
        match c {
            '"' | '\\' if !escape => {
                out.push('\\');
                out.push(c);
            }
            c if escape || c.is_control() => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A line: text with the characters that trouble a splice, sometimes tag-shaped.
fn line(rng: &mut Rng) -> String {
    let chars = ['a', 'B', '1', ' ', '"', '\\', ']', '[', ',', '{', '}', ':', '|', 'é', '€', '😀', '\n'];
    let mut s: String = (0..rng.below(6)).map(|_| *pick(rng, &chars)).collect();
    match rng.below(4) {
        0 => s = format!("2|{}{s}", pick(rng, &["Banker", "Test\"goblin", "Tést\\x"])),
        1 => s = format!("2|Banker{}", "|".repeat(rng.below(12))),
        _ => {}
    }
    s
}

/// One of `pool`, encoded.
fn line_of(rng: &mut Rng, pool: &[String]) -> String {
    let l = pick(rng, pool).clone();
    encode(rng, &l)
}

/// A value for another key, or a junk item under "6": decoy "6" lists inside.
fn junk(rng: &mut Rng, pool: &[String], depth: usize) -> String {
    let deep = depth < 3;
    match rng.below(if deep { 8 } else { 5 }) {
        0 => "null".into(),
        1 => pick(rng, &["0", "-1.5e3", "true", "17"]).to_string(),
        2 | 3 => line_of(rng, pool),
        4 => "[]".into(),
        5 => {
            let items: Vec<String> = (0..rng.below(4)).map(|_| junk(rng, pool, depth + 1)).collect();
            format!("[{}{}]", space(rng), items.join(&format!(",{}", space(rng))))
        }
        _ => {
            let key = if rng.below(2) == 0 { "\"6\"" } else { "\"\\u0036\"" };
            let inner = junk(rng, pool, depth + 1);
            format!("{{{}{key}{}:{}[{inner}]{}}}", space(rng), space(rng), space(rng), space(rng))
        }
    }
}

/// What makes two lines one entry in groups_hl.json: a tag's name and padded slots.
fn identity(line: &str) -> (bool, String, Vec<String>) {
    let mut parts = line.split('|');
    if parts.next() == Some("2") {
        if let Some(name) = parts.next().filter(|n| !n.is_empty()) {
            let mut slots: Vec<String> = parts.map(str::to_string).collect();
            if slots.len() <= 10 {
                slots.resize(10, String::new());
                return (true, name.to_string(), slots);
            }
        }
    }
    (false, line.to_string(), Vec::new())
}

fn one_case(rng: &mut Rng, case: usize) {
    let pool: Vec<String> = (0..1 + rng.below(6)).map(|_| line(rng)).collect();
    // Top-level members, unique keys, "6" (maybe escaped) among them or not.
    let mut keys: Vec<&str> = ["0", "1", "3", "x\"y", "é", "60"].into_iter().filter(|_| rng.below(2) == 0).collect();
    let six = rng.below(5) != 0;
    if six {
        keys.insert(rng.below(keys.len() + 1), "6");
    }
    let mut members = Vec::new();
    for key in &keys {
        let name = if *key == "6" && rng.below(2) == 0 { "\"\\u0036\"".to_string() } else { encode(rng, key) };
        let value = if *key == "6" {
            let items: Vec<String> =
                (0..rng.below(7)).map(|_| if rng.below(4) == 0 { junk(rng, &pool, 1) } else { line_of(rng, &pool) }).collect();
            let sep = format!("{},{}", space(rng), space(rng));
            format!("[{}{}{}]", space(rng), items.join(&sep), space(rng))
        } else {
            junk(rng, &pool, 0)
        };
        members.push(format!("{}{name}{}:{}{value}{}", space(rng), space(rng), space(rng), space(rng)));
    }
    let bom = if rng.below(4) == 0 { BOM } else { "" };
    let text = format!("{bom}{}{{{}{}}}{}", space(rng), members.join(","), space(rng), space(rng));
    let edit = |l: &String| LineEdit { file: GROUPS.into(), line: l.clone() };
    let fresh: Vec<String> = (0..rng.below(3)).map(|_| line(rng)).collect();
    let add: Vec<LineEdit> = pool.iter().chain(&fresh).filter(|_| rng.below(3) == 0).map(edit).collect();
    let remove: Vec<LineEdit> = pool.iter().filter(|_| rng.below(3) == 0).map(edit).collect();

    let out = apply_edits([(GROUPS, text.as_bytes())], &add, &remove).unwrap_or_else(|e| panic!("case {case}: {e}\n{text}"));

    // What serde says it should be.
    let before = parse(text.as_bytes());
    let removed: BTreeSet<&str> = remove.iter().map(|e| e.line.as_str()).collect();
    let list = before.iter().find(|(k, _)| k == "6").map(|(_, v)| v.as_array().unwrap().clone()).unwrap_or_default();
    let kept: Vec<Value> = list.iter().filter(|v| !v.as_str().is_some_and(|l| removed.contains(l))).cloned().collect();
    let mut seen: BTreeSet<_> = kept.iter().filter_map(Value::as_str).map(identity).collect();
    let added: Vec<Value> = add.iter().filter(|e| seen.insert(identity(&e.line))).map(|e| Value::from(e.line.clone())).collect();
    let mut want = before.clone();
    match want.iter_mut().find(|(k, _)| k == "6") {
        Some((_, v)) => *v = Value::from([kept.clone(), added.clone()].concat()),
        None if !added.is_empty() => want.push(("6".into(), Value::from(added.clone()))),
        None => {}
    }
    let changed = kept.len() != list.len() || !added.is_empty();
    match out.get(GROUPS) {
        None => assert!(!changed, "case {case}: a change not written\n{text}"),
        Some(data) => {
            assert!(changed, "case {case}: written without a change\n{text}");
            assert_eq!(out.len(), 1);
            let got = std::str::from_utf8(data).unwrap();
            assert_eq!(got.starts_with(BOM), !bom.is_empty(), "case {case}: byte order mark\n{text}\n{got}");
            assert_eq!(parse(data), want, "case {case}\n{text}\n{got}");
        }
    }
}

#[test]
fn random_files_edit_as_serde_says() {
    let cases = std::env::var("OSRS_EDIT_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(5000);
    let mut rng = Rng::new(0x5eed_4a11);
    for case in 0..cases {
        one_case(&mut rng, case);
    }
}
