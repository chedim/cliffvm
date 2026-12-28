//! The authored change feed (#1143): `changes(since)` returns the writes the seat DECIDED on — outside (person/host/driver/link) and a **setter's** — since the round
//! `since`, as `{head, rows: [{seq, eid, prop, new, by}]}`. A **getter's recompute** and a **`VIRTUAL`** entity are NOT changes: they are the engine's bookkeeping, not the
//! mind's input. This is the feed the react loop's window reads: `changes(this.cursor)`, the cursor a prop the loop advances so the getter recomputes each round.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

const PACK: &str = "PACK ch 1
PROP Q.cursor: number
PROP T.n: number
VIRTUAL Gone
Box.go on-setter make:
  ALWAYS:
    ('T:x').n = 5
T.double getter: this.n
Q.read getter: changes(this.cursor)
Q.head getter: changes(this.cursor)['head']
";

fn seat() -> Host {
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("ch", PACK).unwrap();
    h.rebuild();
    h
}

fn has(v: &J, eid: &str, prop: &str) -> bool {
    v.get("rows").and_then(|r| r.as_array()).map_or(false, |rows| {
        rows.iter().any(|r| r.get("eid").and_then(|x| x.as_str()) == Some(eid) && r.get("prop").and_then(|x| x.as_str()) == Some(prop))
    })
}

/// advance the cursor: a write to a prop the getter reads, so it recomputes (a plain getter has no dep on the feed).
fn cursor(h: &Host, c: i64) { h.write("Q:q", "cursor", json!(c), "person"); }

#[test]
fn a_setter_write_is_a_change_and_a_getter_recompute_is_not() {
    let h = seat();
    h.born("Box:a", "Box", props(json!({})), "person");
    h.born("Q:q", "Q", props(json!({})), "person");
    h.write("Box:a", "go", json!(1), "person");   // the setter writes ('T:x').n = 5 (a change); T:double recomputes (a getter: not a change)
    cursor(&h, 0);                                 // force the getter to recompute over the whole feed
    let v = h.get("Q:q", "read");
    assert!(has(&v, "T:x", "n"), "the setter's write is a change: {v}");
    assert!(!has(&v, "T:x", "double"), "a getter recompute is NOT a change: {v}");
    assert!(v.get("head").and_then(|h| h.as_i64()).unwrap_or(0) > 0, "the feed has a head: {v}");
}

#[test]
fn a_virtual_write_is_not_a_change() {
    let h = seat();
    h.born("Box:a", "Box", props(json!({})), "person");
    h.born("Q:q", "Q", props(json!({})), "person");
    h.write("Gone:v", "n", json!(9), "person");   // a VIRTUAL entity: never stored, so never a change the model reads
    cursor(&h, 0);
    let v = h.get("Q:q", "read");
    assert!(!has(&v, "Gone:v", "n"), "a VIRTUAL write is not a change: {v}");
}

#[test]
fn the_head_advances_with_each_authored_write() {
    let h = seat();
    h.born("Box:a", "Box", props(json!({})), "person");
    h.born("Q:q", "Q", props(json!({})), "person");
    cursor(&h, 0);
    let h0 = h.get("Q:q", "head").as_i64().unwrap_or(0);
    h.write("Box:a", "go", json!(1), "person");   // births T:x and writes T:x.n
    cursor(&h, 0);
    let h1 = h.get("Q:q", "head").as_i64().unwrap_or(0);
    assert!(h1 > h0, "the first authored write moved the head: {h0} -> {h1}");
}

#[test]
fn the_host_feed_is_the_rows_a_mind_reads_over_the_link() {
    let h = seat();
    h.born("Box:a", "Box", props(json!({})), "person");
    h.write("Box:a", "go", json!(1), "person");   // the setter writes T:x.n = 5
    let rows = h.feed(0);
    assert!(rows.iter().any(|r| r.get("eid").and_then(J::as_str) == Some("T:x") && r.get("prop").and_then(J::as_str) == Some("n")),
        "Host::feed carries the authored write (the peer's Op::Changes answer): {rows:?}");
    let head = rows.iter().filter_map(|r| r.get("seq").and_then(J::as_i64)).max().unwrap_or(0);
    assert!(h.feed(head).is_empty(), "nothing is newer than the head");
}
