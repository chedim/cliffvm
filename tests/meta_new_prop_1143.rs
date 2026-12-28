//! A getter that reads `meta(eid)` runs again when the entity gains a property it did not hold when the getter last ran (docs/c1f-stdlib.md, `meta`: "a getter that reads it recomputes when the entity's properties change"). The first message of a fresh chat is such a property.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn a_getter_over_meta_properties_sees_a_property_written_after_it_first_ran() {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("meta-new-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("room", "PACK room 1\nPROP Room.other: number\nPROP Room.last: text\nRoom.names getter: meta(this.eid)['properties']\n").unwrap();
    h.rebuild();
    h.born("Room:a", "Room", props(json!({})), "person");
    h.pump();
    assert_eq!(h.get("Room:a", "names"), json!([]));
    h.write("Room:a", "last", json!("m1"), "person");
    h.pump();
    assert_eq!(h.get("Room:a", "names"), json!(["last"]), "a new property is a change of what the entity holds");
    h.write("Room:a", "last", json!("m2"), "person");
    h.write("Room:a", "other", json!(1), "person");
    h.pump();
    assert_eq!(h.get("Room:a", "names"), json!(["last", "other"]));
}
