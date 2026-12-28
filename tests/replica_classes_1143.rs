//! The class set of an entity is the same on every peer (#1143, operator 2026-12-26): a replica carries the owner's class list (`parents`, nearest first), asked of the owner as soon as the replica is
//! held (a reader of one of its values need not read `parents` itself), and recomputed when the owner changes it. Only the LIST is shared: no getter or setter runs on a replica.
use cliffvm::fields::LinkVal;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const X: &str = "p7a1b2c3d::Process:x";
// the readers read a VALUE of the replica and count the entities of a class: none reads its `parents`
const PACK: &str = "PACK r 1\nPROP Box.k: number\nBox.n getter: ${'p7a1b2c3d::Process:x'}['n']\nBox.seen getter: len(instances('Temporary'))\nTemporary.never getter: 'ran'\n";

fn seat() -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("r", PACK).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"k": 1})), "person");
    h.pump();
    h
}
fn feed(h: &Host, v: J, rev: f64) { h.feed_val(X, LinkVal::Props(props(v)), rev); }

#[test]
fn a_replica_asks_its_owner_for_its_class_list_and_carries_it() {
    let h = seat();
    feed(&h, json!({"n": 1}), 1.0);
    assert_eq!(h.get("Box:a", "seen"), json!(0), "the eid class is the birth default");
    assert!(h.link_keys().contains(&(X.to_string(), "parents".to_string())), "a held replica asks for its class list: {:?}", h.link_keys());
    feed(&h, json!({"parents": ["cls:process", "cls:temporary"]}), 2.0);
    assert_eq!(h.get("Box:a", "seen"), json!(1), "instances('Temporary') lists it");
    assert_eq!(h.get(X, "never"), J::Null, "only the list is shared: no getter of the class runs on a replica");
    feed(&h, json!({"parents": ["cls:process"]}), 3.0);
    assert_eq!(h.get("Box:a", "seen"), json!(0), "the owner drops the class: the replica drops it");
}
