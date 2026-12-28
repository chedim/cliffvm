//! `Class.prop on-write name:` (#1143): the handler of a write to a property a getter computes. It runs for writes only (never for the getter's own changes), sees the written value,
//! and the getter is computed again afterwards: the written value does not take its place.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

const PACK: &str = "PACK p 1\nPROP Thing.got: text\nPROP Thing.source: text\nPROP Thing.runs: number\nThing.v getter: this.source\nThing.v on-write save:\n  this.got = this.v\n  this.runs += 1\n";

fn host(pack: &str) -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", pack).unwrap();
    h.rebuild();
    h.born("Thing:x", "Thing", json!({"source": "a"}).as_object().unwrap().clone() as Map<String, J>, "person");
    h.pump();
    h
}
fn write(h: &Host, prop: &str, v: J) { h.write("Thing:x", prop, v, "person"); h.pump(); }

#[test]
fn the_getters_own_value_and_its_changes_are_not_writes() {
    let h = host(PACK);
    assert_eq!(h.get("Thing:x", "v"), json!("a"));
    write(&h, "source", json!("b"));
    assert_eq!((h.get("Thing:x", "v"), h.get("Thing:x", "runs")), (json!("b"), J::Null), "the getter changed: no write, no run");
}

#[test]
fn a_write_runs_the_handler_with_the_value_and_the_getter_comes_back() {
    let h = host(PACK);
    write(&h, "v", json!("written"));
    assert_eq!((h.get("Thing:x", "got"), h.get("Thing:x", "runs")), (json!("written"), json!(1)));
    assert_eq!(h.get("Thing:x", "v"), json!("a"), "the source did not change, so neither did the property");
    write(&h, "v", json!("again"));
    assert_eq!((h.get("Thing:x", "got"), h.get("Thing:x", "runs")), (json!("again"), json!(2)), "a later write runs it again");
}

#[test]
fn a_handler_that_changes_the_source_is_followed_by_the_getter() {
    let h = host("PACK p 1\nPROP Thing.source: text\nThing.v getter: this.source\nThing.v on-write save:\n  this.source = this.v + '!'\n");
    write(&h, "v", json!("n"));
    assert_eq!((h.get("Thing:x", "source"), h.get("Thing:x", "v")), (json!("n!"), json!("n!")));
}

#[test]
fn an_on_setter_of_the_same_property_still_hears_the_getters_changes() {
    let h = host("PACK p 1\nPROP Thing.log: text\nPROP Thing.source: text\nThing.v getter: this.source\nThing.v on-setter seen:\n  this.log += this.v\n");
    write(&h, "source", json!("b"));
    assert!(h.get("Thing:x", "log").as_str().unwrap().ends_with('b'), "{}", h.get("Thing:x", "log"));
}
