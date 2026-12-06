//! THE DERIVATION MODE (docs/field-as-derivation.md): with `field_derivation` on, only `Pack` entities persist — every other
//! entity is memory-only (its data comes back through a source, not a stored row); with it off, the old behavior is unchanged,
//! so the engine stays bootable while the packs and sources migrate.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn seat(derivation: bool) -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    o.derivation = derivation;
    Host::open(o).unwrap()
}
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn in_derivation_only_packs_persist() {
    let h = seat(true);
    h.born("Thing:x", "Thing", props(json!({})), "person");
    h.write("Thing:x", "text", json!("hi"), "person");
    assert!(!h.rows().contains_key("Thing:x"), "a non-Pack entity is memory-only in derivation");
    h.born("Pack:demo", "Pack", props(json!({})), "person");
    h.write("Pack:demo", "text", json!("PACK demo 1\nVIRTUAL D\nD.k getter: 1\n"), "person");
    assert!(h.rows().contains_key("Pack:demo"), "a Pack persists in derivation");
}

#[test]
fn without_derivation_everything_persists() {
    let h = seat(false);
    h.born("Thing:x", "Thing", props(json!({})), "person");
    h.write("Thing:x", "text", json!("hi"), "person");
    assert!(h.rows().contains_key("Thing:x"), "the old behavior: every entity persists");
}

#[test]
fn in_derivation_a_write_without_a_setter_lands_on_the_port() {
    let mut o = Options::new(None);
    o.effects = false;
    o.derivation = true;
    let h = Host::open(o).unwrap();
    h.load_pack("t", "PACK t 1\nC.x on-setter s:\n  this.y = 7\nC.z getter: this.z\n").unwrap();
    h.born("C:1", "C", props(json!({})), "person");
    h.write("C:1", "x", json!(1), "person");   // x has a setter: it runs and writes y
    assert_eq!(h.get("C:1", "y"), json!(7), "the setter's write lands");
    h.write("C:1", "z", json!(9), "person");   // z has no setter: it lands on the port (a real entity), read by the getter
    h.rebuild();                                // the seat recomputes readers on the next round
    assert_eq!(h.get("C:1", "z"), json!(9), "a write with no setter lands on the port");
}
