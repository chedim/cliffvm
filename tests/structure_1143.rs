//! E2 (the read path, docs/messenger.md): `structure(cls)` reports a class's getters/setters and the PACK that OWNS each definition -- so a model that may only author packs can see the
//! graph's shape and who owns it (inferred types are the contracts snapshot's, `seat-tests/tests/contracts.rs`; this is the live shape).
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn seat() -> Host { let mut o = Options::new(None); o.effects = false; Host::open(o).unwrap() }
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn structure_reports_a_classs_definitions_and_their_owning_pack() {
    let h = seat();
    h.load_pack("base", "PACK base 1\nBox.x getter: 1\nBox.x on-setter setx:\n  this.y = 9\nBox.y getter: 2\n").unwrap();
    h.load_pack("probe", "PACK probe 1\nIMPORT base 1\nProbe.s getter: structure('Box')\n").unwrap();
    h.born("Probe:one", "Probe", props(json!({})), "test");
    h.rebuild();
    let s = h.get("Probe:one", "s");
    assert_eq!(s["class"], json!("Box"), "{s}");
    assert_eq!(s["owner"], json!("base"), "the owning pack: {s}");
    assert_eq!(s["getters"]["x"], json!("base"), "getter x is defined by base: {s}");
    assert_eq!(s["getters"]["y"], json!("base"), "getter y too: {s}");
    assert_eq!(s["setters"]["x"]["name"], json!("setx"), "the setter on x is setx: {s}");
    assert_eq!(s["setters"]["x"]["pack"], json!("base"), "owned by base: {s}");
}

#[test]
fn structure_of_the_empty_name_lists_every_class() {
    let h = seat();
    h.load_pack("base", "PACK base 1\nBox.x getter: 1\nRig.z getter: 2\n").unwrap();
    h.load_pack("probe", "PACK probe 1\nIMPORT base 1\nProbe.all getter: structure('')\n").unwrap();
    h.born("Probe:one", "Probe", props(json!({})), "test");
    h.rebuild();
    let s = h.get("Probe:one", "all");
    assert_eq!(s["Box"]["owner"], json!("base"), "{s}");
    assert_eq!(s["Rig"]["getters"]["z"], json!("base"), "{s}");
}
