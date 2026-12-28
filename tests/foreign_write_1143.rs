//! A write to an entity another namespace owns goes to its OWNER (#1143, operator 2026-11-28: "make all writes to remote entities work that way"): an id with a leading `ns::` that is not this VM's namespace
//! is foreign, and a setter's (or a block's) write to it is not made here. The host keeps it for the link of that namespace (`Host::take_forwarded`: what a driver carries to the owner), who decides; no entity is
//! made for a write. With no link up to that namespace (`Host::set_linked`) the WRITER is refused at once, as for any refused write (`refused` on it). The seat's own namespace and the bare ids stay local, and a
//! write from OUTSIDE (a driver, the link feeding a value) is not a setter's: it is applied as before.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const PACK: &str = "PACK w 1\nPROP Note.text: text\nPROP Bare.n: number\nPROP Box.n: number\nPROP Own.n: number\nOwn.k getter: 1\nBare.k getter: 1\nBox.go on-setter w:\n  ALWAYS:\n    ('p7a1b2c3d::Shell:main').view = 'settings'\n    ('membrane::Own:x').n = 1\n    Bare:y.n = 2\n";

fn seat(linked: bool) -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("w", PACK).unwrap();
    if linked { h.set_linked("p7a1b2c3d", true); }
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h
}

#[test]
fn a_setters_write_to_another_namespace_is_kept_for_the_link_of_its_owner_and_not_made_here() {
    let h = seat(true);
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(!h.snapshot().contains_key("p7a1b2c3d::Shell:main"), "the entity is the owner's: it is not made here");
    assert!(h.take_forwarded(&|ns| ns == "someone-else").is_empty(), "another link is not given it");
    let out = h.take_forwarded(&|ns| ns == "p7a1b2c3d");
    assert_eq!(out.len(), 1, "one write: {out:?}");
    assert_eq!((out[0].0.as_str(), out[0].1.as_str(), &out[0].2, out[0].3.as_str()), ("p7a1b2c3d::Shell:main", "view", &json!("settings"), "Box:a"), "the write, and the entity that wrote it");
    assert!(h.take_forwarded(&|_| true).is_empty(), "taken once");
    assert_eq!(h.get("membrane::Own:x", "n"), json!(1), "the seat's own namespace is local");
    assert_eq!(h.get("Bare:y", "n"), json!(2), "a bare id is local");
}

#[test]
fn every_write_is_one_more_and_a_write_from_outside_is_applied_here() {
    let h = seat(true);
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    h.write("Box:a", "go", json!(2), "person");
    h.pump();
    assert_eq!(h.take_forwarded(&|_| true).len(), 2, "two writes, two");
    // the link feeding a value, or a driver, writes from outside: that is the owner's word arriving, applied as before
    h.born("p7a1b2c3d::Note:n", "Note", props(json!({"text": "from the owner"})), "link:val");
    assert_eq!(h.get("p7a1b2c3d::Note:n", "text"), json!("from the owner"));
}

#[test]
fn a_write_to_a_namespace_with_no_link_is_refused_on_the_writer_at_once() {
    let h = seat(false);
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    let why = h.get("Box:a", "refused").to_string();
    assert!(why.contains("refused") && why.contains("p7a1b2c3d") && why.contains("not connected"), "the writer is told: {why}");
    assert!(!h.snapshot().contains_key("p7a1b2c3d::Shell:main"), "and nothing was made");
}

#[test]
fn a_double_colon_inside_a_key_is_the_keys_and_not_a_namespace() {
    // a namespace is the text before a LEADING `::` and has no `:` in it (`membrane::Thing:k` is a Thing); `Keep:a::b` is an ordinary local entity whose key holds `::`
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("k", "PACK k 1\nPROP Note.text: text\nPROP Box.n: number\nPROP Keep.n: number\nKeep.kind getter: 'keep'\nBox.go on-setter k:\n  ALWAYS:\n    ('Keep:a::b').n = 1\n").unwrap();
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert_eq!(h.get("Keep:a::b", "n"), json!(1), "the write is made here");
    assert!(h.get("Box:a", "refused").is_null(), "and nobody was asked: {:?}", h.get("Box:a", "refused"));
}

// ---- a birth and a death of another namespace's entity go to its owner too (prop "": `{cls, props}` is a birth, null a death) -----------------------------------------------------------------------
const BORN: &str = "PACK b 1\nPROP Box.n: number\nPROP Note.text: text\nNote.kind getter: 'note'\nBox.go on-setter b:\n  ALWAYS:\n    ('p7a1b2c3d::Note:x') = Note(text: 'hi', n: 2)\n    ('p7a1b2c3d::Note:y') = None\n    ('Note:local') = Note(text: 'here')\n";

#[test]
fn a_constructor_and_a_death_aimed_at_another_namespace_are_kept_for_its_owner() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("b", BORN).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(!h.snapshot().contains_key("p7a1b2c3d::Note:x"), "the owner's entity is not made here");
    assert_eq!(h.get("Note:local", "text"), json!("here"), "a constructor of this VM's own id is made here");
    let out = h.take_forwarded(&|ns| ns == "p7a1b2c3d");
    assert_eq!(out.len(), 2, "a birth and a death: {out:?}");
    let birth = out.iter().find(|o| o.0 == "p7a1b2c3d::Note:x").unwrap_or_else(|| panic!("{out:?}"));
    assert_eq!((birth.1.as_str(), &birth.2["cls"], &birth.2["props"]["text"], &birth.2["props"]["n"]), ("", &json!("Note"), &json!("hi"), &json!(2)), "a birth is `prop: \"\"` with the class and the properties: {birth:?}");
    let death = out.iter().find(|o| o.0 == "p7a1b2c3d::Note:y").unwrap_or_else(|| panic!("{out:?}"));
    assert_eq!((death.1.as_str(), &death.2), ("", &J::Null), "a death is `prop: \"\"` with null");
}

const BORN_FROM_VALUES: &str = "PACK b 1\nPROP Note.text: text\nPROP Box.n: number\nNote.kind getter: 'note'\nBox.go on-setter b:\n  ALWAYS:\n    ('p7a1b2c3d::Note:x') = make('Note', {'text': 'hi', 'n': 2})\n";

#[test]
fn a_birth_from_values_goes_to_the_owner_as_one_write_with_every_property() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("b", BORN_FROM_VALUES).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(!h.snapshot().contains_key("p7a1b2c3d::Note:x"));
    let out = h.take_forwarded(&|ns| ns == "p7a1b2c3d");
    assert_eq!(out.len(), 1, "ONE birth: {out:?}");
    assert_eq!((out[0].0.as_str(), out[0].1.as_str(), &out[0].2["cls"], &out[0].2["props"]["text"], &out[0].2["props"]["n"]), ("p7a1b2c3d::Note:x", "", &json!("Note"), &json!("hi"), &json!(2)));
}

#[test]
fn a_constructor_aimed_at_a_namespace_with_no_link_is_refused_on_the_writer() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("b", BORN).unwrap();
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(h.get("Box:a", "refused").to_string().contains("not connected"), "the writer is told: {}", h.get("Box:a", "refused"));
    assert!(!h.snapshot().contains_key("p7a1b2c3d::Note:x"), "and nothing was made");
}

// ---- a writer knows what is still on its way: `outbox` counts its forwarded writes the owner has not answered ---------------------------------------------------------------------------------------
#[test]
fn the_writer_counts_its_forwarded_writes_until_the_owner_answers_each() {
    let h = seat(true);
    assert!(h.get("Box:a", "outbox").is_null() || h.get("Box:a", "outbox") == json!(0));
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    h.write("Box:a", "go", json!(2), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "outbox"), json!(2), "two writes are on their way");
    h.answered("Box:a");
    h.pump();
    assert_eq!(h.get("Box:a", "outbox"), json!(1), "one answered ok");
    h.refuse("Box:a", "refused: argv is not writable".to_string());
    h.pump();
    assert_eq!(h.get("Box:a", "outbox"), json!(0), "one refused: nothing is left on its way");
    assert!(h.get("Box:a", "refused").to_string().contains("argv is not writable"), "and the writer is told");
}

#[test]
fn a_write_refused_at_once_is_never_counted() {
    let h = seat(false);
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(h.get("Box:a", "outbox").is_null() || h.get("Box:a", "outbox") == json!(0), "nothing was sent: {:?}", h.get("Box:a", "outbox"));
}
