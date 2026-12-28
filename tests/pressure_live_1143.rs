//! THE MEMORY POLICY JUDGES WHAT THE PROCESS HOLDS AND GIVES BACK WHAT IT HAS FREED (#1143, Memo 2026-11-29: the process sat at 3.0-3.5 GB physical footprint against a 2.95 GB line, though a seat booted
//! on the same store keeps about 0.3 GB of live data: after the boot's burst of loads the allocator kept the freed pages (`MALLOC_SMALL (empty)` hundreds of MB dirty), the footprint stayed over the line,
//! and the policy evicted and reloaded for ever, 100% of a core). Two rules: the policy's reading is the LIVE bytes the counting allocator knows (the footprint only where no counter is installed), and
//! every eviction pass that took something out asks the allocator to give the freed pages back (a best effort: on macOS 26 the call freed nothing on a fragmented heap in the probe, so the first rule is the one that stops the churn).
mod common;

use cliffvm::host::{give_back_freed_pages, pressure_bytes, Host, MemoryConfig, Options};
use serde_json::{json, Map, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const MB: u64 = 1 << 20;

#[test]
fn the_reading_is_the_live_bytes_when_a_counter_is_installed_and_the_footprint_when_it_is_not() {
    assert_eq!(pressure_bytes(Some(10 * MB), Some(100 * MB)), Some(10 * MB), "live bytes win: the footprint holds pages the allocator has not given back");
    assert_eq!(pressure_bytes(None, Some(100 * MB)), Some(100 * MB), "no counter: the footprint");
    assert_eq!(pressure_bytes(None, None), None, "no reading at all: no pressure is judged");
}

fn host() -> (Host, Arc<AtomicU64>, Arc<AtomicU64>) {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("pressure-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("p", "PACK p 1\nPROP Thing.n: number\nThing.val getter: 1\n").unwrap();
    h.rebuild();
    let rss = Arc::new(AtomicU64::new(0));
    let r2 = rss.clone();
    h.set_rss_reading(Box::new(move || Some(r2.load(Ordering::SeqCst))));
    h.set_memory(MemoryConfig { budget_mb: Some(100), soft: Some(0.6), hard: Some(0.9), batch: Some(1000) });
    let relieved = Arc::new(AtomicU64::new(0));
    let c2 = relieved.clone();
    h.set_relief(Box::new(move || { c2.fetch_add(1, Ordering::SeqCst); }));
    (h, rss, relieved)
}

#[test]
fn an_eviction_pass_gives_the_freed_pages_back_and_a_quiet_pass_does_not() {
    let (h, rss, relieved) = host();
    for i in 0..20 { h.born(&format!("Thing:{i}"), "Thing", props(json!({"n": i})), "person"); }
    h.pump();
    for _ in 0..5 { h.tick(); h.pump(); }
    assert_eq!(relieved.load(Ordering::SeqCst), 0, "no pressure, no pass, nothing given back");
    rss.store(95 * MB, Ordering::SeqCst);
    for _ in 0..20 { if h.snapshot().keys().filter(|k| k.starts_with("Thing:")).count() == 0 { break; } h.tick(); h.pump(); }
    assert!(!h.snapshot().keys().any(|k| k.starts_with("Thing:")), "the things left");
    assert!(relieved.load(Ordering::SeqCst) >= 1, "the pass that took them out gave the freed pages back");
    rss.store(0, Ordering::SeqCst);
    let after = relieved.load(Ordering::SeqCst);
    for _ in 0..5 { h.tick(); h.pump(); }
    assert_eq!(relieved.load(Ordering::SeqCst), after, "and a tick with no pressure does not");
}

#[test]
fn giving_the_freed_pages_back_is_safe_to_call_at_any_time() {
    // what it frees is the allocator's to decide (on macOS 26 `malloc_zone_pressure_relief` returned 0 bytes on a fragmented heap in the probe of 2026-11-29: the live bytes, not this, carry the policy)
    let keep: Vec<Vec<u8>> = (0..1000).map(|i| vec![i as u8; 64]).collect();
    give_back_freed_pages();
    give_back_freed_pages();
    assert_eq!(keep.len(), 1000);
}
