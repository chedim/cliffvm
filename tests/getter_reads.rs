//! `reads(eid)` (#1143): what each getter of an entity reads now, as `{getter: [{eid, prop}, ...]}` (sorted, no duplicates, never the getter's own cell). A getter that reads
//! nothing is not listed; an entity that is not loaded, or has no getter that read anything, answers an empty dict. The picture of the graph draws these as edges.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::json;

const PACK: &str = "PACK gr 1
PROP T.n: number
PROP Q.tick: number
PROP Q.who: text
T.double getter: this.n * 2
T.both getter: this.n + U:u.m
T.none getter: 5
Q.read getter: [this.tick, reads('T:t')][1]
Q.ghost getter: [this.who, reads('Z:none')][1]
";

fn seat() -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("gr", PACK).unwrap();
    h.rebuild();
    h.born("U:u", "U", Default::default(), "person");
    h.write("U:u", "m", json!(2), "person");
    h.born("T:t", "T", Default::default(), "person");
    h.born("Q:q", "Q", Default::default(), "person");
    h.write("T:t", "n", json!(1), "person");
    h.write("Q:q", "tick", json!(1), "person");
    h
}

#[test]
fn a_getter_lists_what_it_read() {
    let h = seat();
    h.write("Q:q", "tick", json!(2), "person");
    let r = h.get("Q:q", "read");
    assert_eq!(r["double"], json!([{"eid": "T:t", "prop": "n"}]), "{r}");
    assert_eq!(r["both"], json!([{"eid": "T:t", "prop": "n"}, {"eid": "U:u", "prop": "m"}]), "{r}");
    assert!(r.get("none").is_none(), "a getter that reads nothing is not listed: {r}");
}

#[test]
fn an_entity_that_is_not_there_answers_an_empty_dict() {
    let h = seat();
    h.write("Q:q", "who", json!("Z:none"), "person");
    assert_eq!(h.get("Q:q", "ghost"), json!({}));
}
