//! `Class.prop[name] on-write n:` (#1143): the handler of a write of ONE key of a map property (`x.prop[key] = value`). `name` is the key, `this.prop[name]` the value (None: the key is removed).
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

const PACK: &str = "PACK p 1\nPROP Box.other: text\nPROP Box.source: object\nPROP Box.log: text\nBox.items getter: this.source\nBox.items[name] on-write set:\n  WHEN this.items[name] == None:\n    this.log += 'gone ' + name + ';'\n  ELSE:\n    this.log += name + '=' + str(this.items[name]) + ';'\nBox.go on-setter run:\n  this.items['a.txt'] = 1\n  FOR k IN ['b', 'c']:\n    this.items[k] = 2\n  this.items['d'] = None\n  (this.other).items['far'] = 3\n";

fn host() -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", PACK).unwrap();
    h.rebuild();
    h.born("Box:y", "Box", Map::new(), "person");
    h.born("Box:x", "Box", json!({"source": {"d": 9}, "other": "Box:y"}).as_object().unwrap().clone() as Map<String, J>, "person");
    h.pump();
    h.write("Box:x", "go", json!(true), "person");
    h.pump();
    h
}

#[test]
fn every_keyed_write_runs_the_handler_with_its_key_and_value() {
    let h = host();
    assert_eq!(h.get("Box:x", "log"), json!("a.txt=1;b=2;c=2;gone d;"), "{}", h.get("Box:x", "refused"));
}

#[test]
fn the_getter_comes_back_and_another_entity_hears_its_own_key() {
    let h = host();
    assert_eq!(h.get("Box:x", "items"), json!({"d": 9}), "the source did not change");
    assert_eq!(h.get("Box:y", "log"), json!("far=3;"));
}

#[test]
fn a_write_through_a_property_that_names_an_entity_still_writes_that_entity() {
    let h = host();
    h.load_pack("q", "PACK q 1\nPROP Box.other: text\nPROP Thing.colour: text\nPROP Thing.ref: text\nThing.go on-setter run:\n  this.ref.colour = 'red'\n").unwrap();
    h.rebuild();
    h.born("Thing:o", "Thing", Map::new(), "person");
    h.born("Thing:t", "Thing", json!({"ref": "Thing:o"}).as_object().unwrap().clone(), "person");
    h.write("Thing:t", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Thing:o", "colour"), json!("red"));
}

#[test]
fn a_dict_written_to_a_keyed_property_writes_those_keys_and_leaves_the_others() {
    let h = host();
    h.write("Box:x", "log", json!(""), "person");
    h.write("Box:x", "items", json!({"new": 5, "d": null}), "person");
    h.pump();
    assert_eq!(h.get("Box:x", "log"), json!("new=5;gone d;"), "{}", h.get("Box:x", "refused"));
    assert_eq!(h.get("Box:x", "items"), json!({"d": 9}), "the property is still what its getter says");
}
