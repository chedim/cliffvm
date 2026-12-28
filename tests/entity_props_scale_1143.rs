//! `Host::entity_props` must not cost the number of ENGINE-PROVIDED port values (#1143, operator 2026-12-16, a seat's profile: 63% of its time was the peer pump calling `entity_props`, which scanned every
//! `(eid, prop)` of the port store to find the few of one entity). The port values of an entity are its cells too, and a read finds them without a walk over the others.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map};
use std::time::Instant;

#[test]
fn an_entity_reads_its_port_values_without_a_scan_of_everyone_elses() {
    let h = Host::open(Options::new(None)).unwrap();
    h.load_pack("note", "PACK note 1\nPROP Note.a: number\n").unwrap();
    h.rebuild();
    let mut p = Map::new(); p.insert("a".into(), json!(1));
    for i in 0..200 { h.born(&format!("Note:{i}"), "Note", p.clone(), "person"); }
    for i in 0..400_000 { h.provide(&format!("Port:{}", i % 50_000), &format!("p{}", i / 50_000), json!(i)); }
    h.provide("Note:7", "receipt", json!("ok"));
    let t = Instant::now();
    for _ in 0..40 { for i in 0..200 { let _ = h.entity_props(&format!("Note:{i}")); } }
    let ms = t.elapsed().as_millis();
    let seven = h.entity_props("Note:7").unwrap();
    assert_eq!(seven["receipt"], json!("ok"), "the port value is still one of the entity's cells");
    assert_eq!(seven["a"], json!(1));
    assert!(ms < 400, "8,000 reads took {ms} ms: each one walked the whole port store");
    h.unprovide("Note:7", "receipt");
    assert!(h.entity_props("Note:7").unwrap().get("receipt").is_none(), "unprovide still removes it");
}
