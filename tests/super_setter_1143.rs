//! `super` in a setter (#1143, operator 2026-11-28): a setter with the SAME NAME as a lower layer's replaces it (docs/c1f-layers.md); a line `super`
//! in the newer one runs the replaced setter's body at that place (its WHEN and writes, and its own `super`), so the newer setter extends it.
//! Without `super` the replacement is as it was (the lower never runs); with nothing below, `super` does nothing.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn host() -> Host { let mut o = Options::new(None); o.effects = false; Host::open(o).unwrap() }
fn born(h: &Host) { h.born("Thing:x", "Thing", Map::new(), "person"); }
const ONE: &str = "PACK one 1\nPROP Thing.order: text\nPROP Thing.a: text\nPROP Thing.b: text\nPROP Thing.c: text\nThing.go on-setter run:\n  WHEN this.go == True:\n    this.a = 'one'\n    this.order = 'one'\n";

#[test]
fn the_newer_setter_runs_the_replaced_one_where_it_says_super() {
    let h = host(); h.load_pack("one", ONE).unwrap();
    h.load_pack("two", "PACK two 1\nIMPORT one 1\nThing.go on-setter run:\n  WHEN this.go == True:\n    this.b = 'two'\n    super\n    this.c = 'after'\n").unwrap();
    h.rebuild(); born(&h);
    h.write("Thing:x", "go", json!(true), "person");
    assert_eq!((h.get("Thing:x", "a"), h.get("Thing:x", "b"), h.get("Thing:x", "c")), (json!("one"), json!("two"), json!("after")), "the lower body ran inside the upper");
}

#[test]
fn without_super_the_replacement_is_total_and_the_lower_whens_still_decide() {
    let h = host(); h.load_pack("one", ONE).unwrap();
    h.load_pack("two", "PACK two 1\nIMPORT one 1\nThing.go on-setter run:\n  WHEN this.go == True:\n    this.b = 'two'\n").unwrap();
    h.rebuild(); born(&h);
    h.write("Thing:x", "go", json!(true), "person");
    assert_eq!((h.get("Thing:x", "a"), h.get("Thing:x", "b")), (J::Null, json!("two")), "no super: the lower never runs");
    let h = host(); h.load_pack("one", ONE).unwrap();
    h.load_pack("two", "PACK two 1\nIMPORT one 1\nThing.go on-setter run:\n  WHEN this.go != None:\n    super\n    this.b = 'two'\n").unwrap();
    h.rebuild(); born(&h);
    h.write("Thing:x", "go", json!(false), "person");
    assert_eq!((h.get("Thing:x", "a"), h.get("Thing:x", "b")), (J::Null, json!("two")), "the lower's own WHEN is false: it writes nothing, the upper goes on");
}

#[test]
fn three_layers_chain_and_a_super_with_nothing_below_does_nothing() {
    let h = host(); h.load_pack("one", ONE).unwrap();
    h.load_pack("two", "PACK two 1\nIMPORT one 1\nThing.go on-setter run:\n  WHEN this.go == True:\n    super\n    this.b = 'two'\n").unwrap();
    h.load_pack("three", "PACK three 1\nIMPORT one 1\nIMPORT two 1\nThing.go on-setter run:\n  WHEN this.go == True:\n    super\n    this.c = 'three'\n").unwrap();
    h.rebuild(); born(&h);
    h.write("Thing:x", "go", json!(true), "person");
    assert_eq!((h.get("Thing:x", "a"), h.get("Thing:x", "b"), h.get("Thing:x", "c")), (json!("one"), json!("two"), json!("three")));
    let h = host();
    h.load_pack("solo", "PACK solo 1\nPROP Thing.b: text\nThing.go on-setter run:\n  WHEN this.go == True:\n    super\n    this.b = 'solo'\n").unwrap();
    h.rebuild(); born(&h);
    h.write("Thing:x", "go", json!(true), "person");
    assert_eq!(h.get("Thing:x", "b"), json!("solo"));
}
