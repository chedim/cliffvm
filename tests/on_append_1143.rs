//! `Class.prop on-append name:` (#1143): the handler of `+=` on a property a getter computes. It is handed only what is added, as `this.prop`; the getter is computed again afterwards.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

const PACK: &str = "PACK p 1\nPROP Thing.words: list of text\nPROP Thing.got: list of text\nPROP Thing.source: text\nThing.v getter: this.source\nThing.v on-write save:\n  this.writes += 1\nThing.v on-append add:\n  this.source += this.v\n  this.got += [this.v]\nThing.go on-setter run:\n  FOR w IN this.words:\n    this.v += w\n";

fn host(source: &str, words: J) -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", PACK).unwrap();
    h.rebuild();
    h.born("Thing:x", "Thing", json!({"source": source, "words": words}).as_object().unwrap().clone() as Map<String, J>, "person");
    h.pump();
    h
}
fn go(h: &Host, v: bool) { h.write("Thing:x", "go", json!(v), "person"); h.pump(); }

#[test]
fn the_handler_gets_only_what_is_added_and_the_getter_comes_back() {
    let h = host("ab", json!(["c"]));
    go(&h, true);
    assert_eq!(h.get("Thing:x", "got"), json!(["c"]), "the addition, not the whole");
    assert_eq!((h.get("Thing:x", "source"), h.get("Thing:x", "v")), (json!("abc"), json!("abc")));
    assert_eq!(h.get("Thing:x", "writes"), J::Null, "an append is not a write: on-write did not run");
}

#[test]
fn the_appends_of_one_run_arrive_together_once() {
    let h = host("", json!(["a", "b", "c"]));
    go(&h, true);
    assert_eq!((h.get("Thing:x", "got"), h.get("Thing:x", "v")), (json!(["abc"]), json!("abc")));
}

#[test]
fn an_addition_equal_to_what_the_property_holds_still_runs_and_so_does_the_next_one() {
    let h = host("a", json!(["a"]));
    go(&h, true);
    assert_eq!(h.get("Thing:x", "v"), json!("aa"));
    go(&h, false);
    assert_eq!((h.get("Thing:x", "v"), h.get("Thing:x", "got")), (json!("aaa"), json!(["a", "a"])));
}

#[test]
fn an_entity_that_the_append_makes_is_handed_the_addition_too() {
    let h = host("", json!(["a"]));
    h.load_pack("q", "PACK q 1\nPROP Thing.words: list of text\nPROP Thing.got: list of text\nIMPORT p 1\nThing.make on-setter run:\n  (Thing:new).v += 'z'\n").unwrap();
    h.rebuild();
    h.write("Thing:x", "make", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Thing:new", "got"), json!(["z"]), "{}", h.get("Thing:x", "refused"));
}
