//! A stored entity's first getter value is not a change, so no `on-setter` hears it (a restore runs no setter); a setter written `on-load` hears it once (#1143).
//! The embed queue stalled on it: its `embed-gone` setter never fired for a queue made from the store (membrane 066fd836).
mod common;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const PACK: &str = "PACK sl 1
PROP Q.xs: list of number
PROP Q.load_n: number
PROP Q.plain_n: number
Q.gone getter: [x for x in this.xs if x > 1]
Q.gone on-setter plain:
  WHEN len(this.gone) > 0:
    this.plain_n = (this.plain_n or 0) + 1
Q.gone on-load first:
  WHEN len(this.gone) > 0:
    this.load_n = (this.load_n or 0) + 1
";
fn tmp() -> String { std::env::temp_dir().join(format!("sol-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string() }
fn open(path: &str) -> Host {
    let mut o = Options::new(Some(path.to_string())); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("sl", PACK).unwrap();
    h
}

#[test]
fn a_loaded_entity_wakes_only_the_on_load_setter_and_a_born_one_wakes_both() {
    let path = tmp();
    {
        let h = open(&path);
        h.rebuild();
        h.born("Q:a", "Q", props(json!({"xs": [1, 2, 3]})), "person"); h.pump();
        assert_eq!((h.get("Q:a", "plain_n"), h.get("Q:a", "load_n")), (json!(1), json!(1)), "born while running: both hear the first value");
    }
    let h = open(&path);
    h.load_stored_entities(); h.rebuild(); h.pump();
    assert_eq!(h.get("Q:a", "plain_n"), json!(1), "a load is quiet for the plain setter");
    assert_eq!(h.get("Q:a", "load_n"), json!(2), "the on-load setter heard the first value after the load");
    h.write("Q:a", "xs", json!([5, 6]), "person"); h.pump();
    assert_eq!((h.get("Q:a", "plain_n"), h.get("Q:a", "load_n")), (json!(2), json!(3)), "after that both are ordinary: a change fires both");
}
