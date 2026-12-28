//! a write lands on a declared property (membrane docs/cliffvm.md, "A write lands on a declared property"; operator 2026-12-27: "we are not php or javascript"): a setter's write, an outside write, a constructor argument and an outside birth to a property that no class of the entity declares are refused
use cliffvm::host::{Host, Options};
use serde_json::json;

const PACK: &str = "PACK ud 1\nPROP Lamp.power: number\nPROP Lamp.go: bool\nPROP Lamp.make: bool\nLamp.hot getter: this.power * 2\n\
Lamp.go on-setter run:\n  WHEN this.go != None:\n    (this.eid).nonsense = 5\n    (this.eid).power = 3\n\
Lamp.make on-setter mk:\n  WHEN this.make != None:\n    ('Lamp:made') = Lamp(power: 1, colour: 'red')\n";

fn seat() -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("ud", PACK).unwrap();
    h.rebuild();
    h.born("Lamp:1", "Lamp", json!({"power": 1}).as_object().unwrap().clone(), "person");
    h.pump();
    h
}
fn refused(h: &Host, e: &str) -> String { h.get(e, "refused").as_str().unwrap_or("").to_string() }

#[test]
fn a_setters_write_to_an_undeclared_property_is_refused_and_the_run_is_undone() {
    let h = seat();
    h.write("Lamp:1", "go", json!(true), "person");
    h.pump();
    assert!(h.get("Lamp:1", "nonsense").is_null(), "nothing is stored: {:?}", h.get("Lamp:1", "nonsense"));
    assert!(refused(&h, "Lamp:1").contains("declared by no class"), "the receipt says why: {}", refused(&h, "Lamp:1"));
    assert_eq!(h.get("Lamp:1", "power"), json!(1), "a setter run is atomic: the refused write undoes that run only, the declared write in it too");
}

#[test]
fn an_outside_write_to_an_undeclared_property_is_refused_and_a_getter_property_is_not_writable_by_accident_of_name() {
    let h = seat();
    h.write("Lamp:1", "other", json!(7), "person");
    h.pump();
    assert!(h.get("Lamp:1", "other").is_null(), "dropped: {:?}", h.get("Lamp:1", "other"));
    assert!(refused(&h, "Lamp:1").contains("declared by no class"), "{}", refused(&h, "Lamp:1"));
    h.write("Lamp:1", "power", json!(5), "person");
    h.pump();
    assert_eq!(h.get("Lamp:1", "power"), json!(5), "a declared property is written");
    h.write("Lamp:1", "other", json!(null), "person");
    h.pump();
}

#[test]
fn a_constructor_argument_to_an_undeclared_property_is_refused() {
    let h = seat();
    h.write("Lamp:1", "make", json!(true), "person");
    h.pump();
    assert!(!h.exists("Lamp:made"), "a setter run is atomic: the refused argument undoes the run, nothing is made");
    assert!(refused(&h, "Lamp:1").contains("declared by no class"), "refused={:?} made.refused={:?}", refused(&h, "Lamp:1"), h.get("Lamp:made", "refused"));
}

#[test]
fn the_properties_of_an_outside_birth_must_be_declared_too() {
    let h = seat();
    h.born("Lamp:2", "Lamp", json!({"power": 2, "colour": "red"}).as_object().unwrap().clone(), "person");
    h.pump();
    assert_eq!(h.get("Lamp:2", "power"), json!(2));
    assert!(h.get("Lamp:2", "colour").is_null(), "an undeclared birth property is not kept: {:?}", h.get("Lamp:2", "colour"));
    assert!(refused(&h, "Lamp:2").contains("declared by no class"), "{}", refused(&h, "Lamp:2"));
}

#[test]
fn an_any_property_takes_a_value_of_any_kind() {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("anyp", "PACK anyp 1\nPROP Cell.val: any\n").unwrap();
    h.rebuild();
    h.born("Cell:1", "Cell", serde_json::Map::new(), "person");
    for v in [json!(3), json!("t"), json!([1, "a"]), json!({"k": 1}), json!(true)] {
        h.write("Cell:1", "val", v.clone(), "person");
        h.pump();
        assert_eq!(h.get("Cell:1", "val"), v, "stored as it came");
        assert!(refused(&h, "Cell:1").is_empty(), "{}", refused(&h, "Cell:1"));
    }
}
