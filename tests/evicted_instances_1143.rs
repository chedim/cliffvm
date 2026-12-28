//! A query over a class lists what the engine EVICTED too (#1143): `instances`, `ordered` and `count_by` do not answer 0 rows because the memory policy took the entities out.
//! (membrane `ChatView.msgs = ordered('Chat','at',True,200)` was empty while the messages were not resident.)
mod common;
use cliffvm::host::{Host, MemoryConfig, Options};
use serde_json::{json, Map, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn tmpfile() -> String { std::env::temp_dir().join(format!("evi-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string() }
const MB: u64 = 1 << 20;
const PACK: &str = "PACK evi 1
PROP Msg.at: number
PROP Msg.room: text
PROP View.poke: number
RESIDENT View
View.n getter: len(instances('Msg')) + (this.poke or 0) * 0
View.kind getter: len(instances('Note')) + (this.poke or 0) * 0
View.top getter: [${m}['at'] for m in ordered('Msg', 'at', True, 3 + (this.poke or 0) * 0)]
View.tally getter: count_by('Msg', 'room' if this.poke != 'x' else 'at')
";

#[test]
fn an_evicted_class_is_still_listed_ordered_and_counted() {
    let mut o = Options::new(Some(tmpfile())); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("evi", PACK).unwrap();
    h.rebuild();
    let rss = Arc::new(AtomicU64::new(0));
    let r2 = rss.clone();
    h.set_rss_reading(Box::new(move || Some(r2.load(Ordering::SeqCst))));
    h.set_memory(MemoryConfig { budget_mb: Some(100), soft: Some(0.6), hard: Some(0.9), batch: Some(1000) });
    h.born("View:v", "View", props(json!({})), "person");
    for i in 0..6 { h.born(&format!("Msg:{i}"), "Msg", props(json!({"at": i, "room": if i % 2 == 0 { "a" } else { "b" } })), "person"); h.write(&format!("Msg:{i}"), "parents", json!(["cls:msg", "cls:note"]), "person"); }
    h.write("View:v", "poke", json!(1), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(6));
    assert_eq!(h.get("View:v", "top"), json!([5, 4, 3]));
    assert_eq!(h.get("View:v", "kind"), json!(6));
    rss.store(95 * MB, Ordering::SeqCst);
    for _ in 0..20 { if (0..6).all(|i| !h.snapshot().contains_key(&format!("Msg:{i}"))) { break; } h.tick(); h.pump(); }
    rss.store(0, Ordering::SeqCst);
    assert!((0..6).all(|i| !h.snapshot().contains_key(&format!("Msg:{i}"))), "the messages were evicted");
    h.write("View:v", "poke", json!(2), "person");   // the view is asked again with nothing resident
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(6), "instances lists the evicted ones");
    assert_eq!(h.get("View:v", "kind"), json!(6), "a kind they carried too");
    assert_eq!(h.get("View:v", "top"), json!([5, 4, 3]), "ordered ends with the right rows (the rows it compares load again)");
    assert_eq!(h.get("View:v", "tally"), json!({"a": 3, "b": 3}));
}
