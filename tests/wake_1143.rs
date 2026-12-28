//! AN EVICTED ENTITY IS STILL SUBSCRIBED (#1143, operator 2026-11-29: a chat turn stalled for ever after the memory policy evicted its round while the tool results were arriving): when the memory policy takes an entity out of the engine,
//! the entity stays subscribed to what its getters read. A change of one of those inputs WAKES it: it loads, its getter is recomputed, and the setter on that getter fires as it does for any real change. A plain load stays quiet (no setter runs
//! because an entity came back); only a change that happened while it was away is told.
mod common;

use cliffvm::host::{Host, MemoryConfig, Options};
use serde_json::{json, Map, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn tmpfile(tag: &str) -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("wake-{tag}-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
const MB: u64 = 1 << 20;
const PACK: &str = "PACK wake 1
PROP Chain.heard: number
PROP Src2.n: number
PROP Waiter.fires: number
PROP Waiter.seen: number
PROP Chain.cp: text
PROP Src.n_result: number
RESIDENT Src
Waiter.val getter: ${'Src:a'}['n_result']
Chain.mid getter: ${'Src:a'}['n_result']
Chain.top getter: ${'Chain:m'}['mid']
Chain.top on-setter note-top:
  WHEN this.top != None and this.cp == 'top':
    this.heard = this.top
Waiter.val on-setter note-val:
  WHEN this.val != None:
    this.seen = this.val
    this.fires = (this.fires or 0) + 1
";

fn host() -> (Host, Arc<AtomicU64>) {
    let mut o = Options::new(Some(tmpfile("w")));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("wake", PACK).unwrap();
    h.rebuild();
    let rss = Arc::new(AtomicU64::new(0));
    let r2 = rss.clone();
    h.set_rss_reading(Box::new(move || Some(r2.load(Ordering::SeqCst))));
    h.set_memory(MemoryConfig { budget_mb: Some(100), soft: Some(0.6), hard: Some(0.9), batch: Some(1000) });
    (h, rss)
}
/// the Waiter leaves the engine: the reading says pressure until it is gone
fn evict(h: &Host, rss: &AtomicU64, eid: &str) {
    rss.store(95 * MB, Ordering::SeqCst);
    for _ in 0..20 { if !h.snapshot().contains_key(eid) { break; } h.tick(); h.pump(); }
    rss.store(0, Ordering::SeqCst);
    assert!(!h.snapshot().contains_key(eid), "{eid} was evicted");
}

#[test]
fn a_change_of_what_an_evicted_getter_reads_wakes_it_and_its_setter_fires() {
    let (h, rss) = host();
    h.born("Src:a", "Src", props(json!({})), "person");
    h.born("Waiter:w", "Waiter", props(json!({})), "person");
    assert_eq!(h.get("Waiter:w", "seen"), J::Null, "the input has no value: the setter has nothing to say");
    evict(&h, &rss, "Waiter:w");
    h.write("Src:a", "n_result", json!(5), "person");
    h.pump();
    assert_eq!(h.get("Waiter:w", "seen"), json!(5), "the waiter was woken by the change and its setter fired");
    assert_eq!(h.get("Waiter:w", "fires"), json!(1), "once");
}

#[test]
fn an_evicted_entity_that_comes_back_with_nothing_changed_fires_nothing() {
    let (h, rss) = host();
    h.born("Src:a", "Src", props(json!({"n_result": 3})), "person");
    h.born("Waiter:w", "Waiter", props(json!({})), "person");
    h.pump();
    let fires = h.get("Waiter:w", "fires");
    evict(&h, &rss, "Waiter:w");
    assert_eq!(h.get("Waiter:w", "seen"), json!(3), "it loads again on a read");
    h.pump();
    assert_eq!(h.get("Waiter:w", "fires"), fires, "a plain load runs no setter");
}

#[test]
fn a_change_reaches_an_evicted_entity_through_another_evicted_entitys_getter() {
    // top reads mid's getter, mid reads Src: both leave, then Src changes (the turn's round reads a call's `out`, and the call reads the Fetch)
    let (h, rss) = host();
    h.born("Src:a", "Src", props(json!({})), "person");
    h.born("Chain:m", "Chain", props(json!({"cp": "mid"})), "person");
    h.born("Chain:t", "Chain", props(json!({"cp": "top"})), "person");
    h.pump();
    evict(&h, &rss, "Chain:m");
    evict(&h, &rss, "Chain:t");
    h.write("Src:a", "n_result", json!(7), "person");
    h.pump();
    assert_eq!(h.get("Chain:t", "heard"), json!(7), "the change went Src -> mid (evicted, no setter) -> top (evicted, setter): top heard it");
}

#[test]
fn a_write_that_is_not_a_result_wakes_nobody() {
    // the evicted waiter reads `n`, not a result: a change of it is an ordinary write, and an evicted history must not be loaded again for it
    let pack = "PACK wake2 1\nPROP Src2.n: number\nRESIDENT Src2\nW2.val getter: ${'Src2:a'}['n']\nW2.val on-setter note-val2:\n  WHEN this.val != None:\n    this.seen = this.val\n";
    let mut o = Options::new(Some(tmpfile("w2")));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("wake2", pack).unwrap();
    h.rebuild();
    let rss = Arc::new(AtomicU64::new(0));
    let r2 = rss.clone();
    h.set_rss_reading(Box::new(move || Some(r2.load(Ordering::SeqCst))));
    h.set_memory(MemoryConfig { budget_mb: Some(100), soft: Some(0.6), hard: Some(0.9), batch: Some(1000) });
    h.born("Src2:a", "Src2", props(json!({})), "person");
    h.born("W2:w", "W2", props(json!({})), "person");
    evict(&h, &rss, "W2:w");
    h.write("Src2:a", "n", json!(5), "person");
    h.pump();
    assert!(!h.snapshot().contains_key("W2:w"), "a plain write did not load the sleeper");
}
