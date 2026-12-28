//! `super.<prop>` in a getter (#1143, operator 2026-11-28): the value the property has from the classes (or pack layers) BELOW the getter that
//! asks, so a nearer class or a newer layer extends the older getter's result instead of replacing it (as the setters stack). `super.<other>`
//! reads another property the same way (the classes below this one). Nothing below: a null with a reason, so `super.x or []` reads it.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn host() -> Host { let mut o = Options::new(None); o.effects = false; Host::open(o).unwrap() }
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const BASE: &str = "PACK base 1\nPROP thing.n: number\nAnimal.tags getter: concat(super.tags or [], ['animal', str(this.n)])\nAnimal.label getter: 'plain'\n";
const CAT: &str = "PACK cat 1\nIMPORT base 1\nCat.tags getter: concat(super.tags, ['cat'])\nCat.label getter: 'cat over ' + join(super.tags, ',') + ' / ' + super.label\nKitten.tags getter: concat(super.tags, ['kitten'])\n";

fn thing(h: &Host, parents: J) {
    h.born("Thing:x", "Thing", props(json!({"n": 1, "parents": parents})), "person");
}

#[test]
fn a_nearer_class_extends_what_the_class_below_gives() {
    let h = host(); h.load_pack("base", BASE).unwrap(); h.load_pack("cat", CAT).unwrap(); h.rebuild();
    thing(&h, json!(["cls:cat", "cls:animal"]));
    assert_eq!(h.get("Thing:x", "tags"), json!(["animal", "1", "cat"]), "super.tags is the class below's value");
}

#[test]
fn three_levels_stack_and_nothing_below_reads_as_a_null_with_a_reason() {
    let h = host(); h.load_pack("base", BASE).unwrap(); h.load_pack("cat", CAT).unwrap(); h.rebuild();
    thing(&h, json!(["cls:kitten", "cls:cat", "cls:animal"]));
    assert_eq!(h.get("Thing:x", "tags"), json!(["animal", "1", "cat", "kitten"]));
    // the bottom getter has nothing below: `super.tags or []` is the empty list (the test above), the bare read is a null
    let h = host(); h.load_pack("bare", "PACK bare 1\nAnimal.t getter: super.t\n").unwrap(); h.rebuild();
    h.born("Animal:a", "Animal", Map::new(), "person");
    assert_eq!(h.get("Animal:a", "t"), J::Null);
}

#[test]
fn super_of_another_property_reads_the_classes_below_this_one() {
    let h = host(); h.load_pack("base", BASE).unwrap(); h.load_pack("cat", CAT).unwrap(); h.rebuild();
    thing(&h, json!(["cls:cat", "cls:animal"]));
    // Cat.label reads super.tags (Animal's alone: no 'cat') and super.label (Animal's 'plain')
    assert_eq!(h.get("Thing:x", "label"), json!("cat over animal,1 / plain"));
}

#[test]
fn a_newer_layer_extends_the_older_layer_of_the_same_class() {
    let h = host();
    h.load_pack("one", "PACK one 1\nThing.t getter: 'one'\n").unwrap();
    h.load_pack("two", "PACK two 1\nIMPORT one 1\nThing.t getter: super.t + '+two'\n").unwrap();
    h.rebuild();
    h.born("Thing:y", "Thing", Map::new(), "person");
    assert_eq!(h.get("Thing:y", "t"), json!("one+two"));
}

#[test]
fn a_change_below_reaches_the_getter_that_uses_super() {
    let h = host(); h.load_pack("base", BASE).unwrap(); h.load_pack("cat", CAT).unwrap(); h.rebuild();
    thing(&h, json!(["cls:cat", "cls:animal"]));
    h.write("Thing:x", "n", json!(2), "person");
    assert_eq!(h.get("Thing:x", "tags"), json!(["animal", "2", "cat"]), "the lower getter's input changed: the upper follows");
}
