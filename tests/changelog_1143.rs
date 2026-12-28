//! The change log (#1143, src/changelog.rs): one numbered log of the entities that changed, one cursor per reader. An entry is dropped only when every reader has read it, so a burst of any size loses
//! nothing (the authored feed `changes` is a ring of 4096 and does lose); with no reader nothing is logged.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map};

fn props() -> Map<String, serde_json::Value> { let mut p = Map::new(); p.insert("a".into(), json!(1)); p }

#[test]
fn a_burst_bigger_than_the_authored_feed_loses_nothing_and_each_reader_reads_it_once() {
    let h = Host::open(Options::new(None)).unwrap();
    h.load_pack("note", "PACK note 1\nPROP Note.a: number\n").unwrap();
    h.rebuild();
    let (a, b) = (h.log_open(), h.log_open());
    for i in 0..10_000 { h.born(&format!("Note:{i}"), "Note", props(), "person"); }
    let got = h.log_read(a);
    assert!((0..10_000).all(|i| got.contains(&format!("Note:{i}"))), "every entity of the burst is in the log");
    assert!(h.log_read(a).is_empty(), "read once");
    assert!(h.log_len().0 >= 10_000, "the other reader has not read: nothing is dropped");
    assert_eq!(h.log_read(b).len(), got.len(), "the second reader reads the same entities");
    assert_eq!(h.log_len().0, 0, "everyone has read: the log is empty");
}

#[test]
fn an_entity_written_many_times_is_one_entry_per_read_and_a_closed_reader_holds_nothing() {
    let h = Host::open(Options::new(None)).unwrap();
    h.load_pack("note", "PACK note 1\nPROP Note.a: number\n").unwrap();
    h.rebuild();
    h.born("Note:1", "Note", props(), "person");
    let (a, b) = (h.log_open(), h.log_open());
    for i in 0..50 { h.write("Note:1", "a", json!(100 + i), "person"); }
    assert_eq!(h.log_read(a), vec!["Note:1".to_string()]);
    h.log_close(b);
    assert_eq!(h.log_len().0, 0, "the reader that left held nothing back");
    h.log_close(a);
    h.write("Note:1", "a", json!(1), "person");
    assert_eq!(h.log_len().0, 0, "no reader: no log");
    assert!(h.log_rev("Note:1") >= 1.0);
}
