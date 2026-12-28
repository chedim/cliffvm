//! `target.prop += value` (#1143): appends to what the property holds.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn run(body: &str) -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", &format!("PACK p 1\nPROP Thing.log: text\nPROP Thing.l: list of number\nPROP Thing.n: number\nPROP Thing.same: bool\nPROP Thing.key: text\nThing.go on-setter run:\n{body}")).unwrap();
    h.rebuild();
    h.born("Thing:x", "Thing", Map::new(), "person");
    h.born("Thing:y", "Thing", Map::new(), "person");
    h.write("Thing:x", "go", json!(true), "person");
    h.pump();
    h
}

#[test]
fn a_property_that_holds_nothing_takes_the_value_and_the_next_one_follows_it() {
    let h = run("    this.log += 'a'\n");
    assert_eq!(h.get("Thing:x", "log"), json!("a"));
    h.write("Thing:x", "go", json!(false), "person");
    h.pump();
    assert_eq!(h.get("Thing:x", "log"), json!("aa"), "a second run appends to what is there");
}

#[test]
fn a_list_takes_the_items_and_a_number_is_added() {
    let h = run("    this.l += [1]\n    this.n += 2\n");
    h.write("Thing:x", "go", json!(false), "person");
    h.pump();
    assert_eq!((h.get("Thing:x", "l"), h.get("Thing:x", "n")), (json!([1, 1]), json!(4)));
}

#[test]
fn every_pass_of_a_for_appends() {
    let h = run("    FOR w IN ['a', 'b', 'c']:\n      this.log += w\n");
    assert_eq!(h.get("Thing:x", "log"), json!("abc"));
}

#[test]
fn another_entity_and_a_computed_name_can_be_appended_to() {
    let h = run("    (Thing:y).log += 'hi'\n    this.['k' + 'ey'] += 'v'\n");
    assert_eq!((h.get("Thing:y", "log"), h.get("Thing:x", "key")), (json!("hi"), json!("v")));
}

#[test]
fn a_comparison_is_not_an_append_and_a_local_cannot_be_appended_to() {
    let h = run("    this.same = 1 + 1 >= 2\n");
    assert_eq!(h.get("Thing:x", "same"), json!(true));
    let mut o = Options::new(None);
    o.effects = false;
    let e = Host::open(o).unwrap().load_pack("q", "PACK q 1\nThing.go on-setter run:\n    n = 1\n    n += 1\n    this.a = n\n").unwrap_err();
    assert!(e.contains("line 4") && e.contains("+="), "{e}");
}

#[test]
fn a_null_value_appends_nothing() {
    let h = run("    this.log += 'a'\n    this.log += None\n");
    assert_eq!(h.get("Thing:x", "log"), json!("a"), "{:?}", h.get("Thing:x", "log") != J::Null);
}

#[test]
fn two_setters_appending_to_each_other_stop_like_any_loop() {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", "PACK p 1\nThing.a on-setter ab:\n  this.b += 'b'\nThing.b on-setter ba:\n  this.a += 'a'\n").unwrap();
    h.rebuild();
    h.born("Thing:x", "Thing", Map::new(), "person");
    h.write("Thing:x", "a", json!("s"), "person");
    h.pump();
    assert_eq!(h.get("Thing:x", "b"), json!("b"), "the chain stopped");
    assert!(h.get("Thing:x", "refused").to_string().contains("loop"), "{}", h.get("Thing:x", "refused"));
}
