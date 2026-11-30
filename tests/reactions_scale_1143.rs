//! A reaction's "last value of each property in the round" is found in ONE pass over the batch, not by a scan of every later write per write (#1143, Memo 2026-11-27:
//! a rebuild's batch is every getter of every entity, 100,000+ writes, and a model's write that rode in it waited minutes while the VM thread compared every pair).
use cliffvm::host::last_of_each;
use serde_json::json;
use std::time::Instant;

fn w(eid: &str, prop: &str, new: i64, writer: &str) -> serde_json::Value { json!({"eid": eid, "prop": prop, "new": new, "writer": writer}) }
fn derived(x: &serde_json::Value) -> bool { x["writer"].as_str().map_or(false, |s| s.starts_with("field:")) }

#[test]
fn only_the_last_write_of_a_property_is_kept() {
    let out = vec![w("A:1", "x", 1, "field:getter"), w("A:2", "x", 1, "field:getter"), w("A:1", "x", 2, "field:getter"), w("A:1", "y", 3, "field:getter")];
    assert_eq!(last_of_each(&out, derived), vec![false, true, true, true]);
}

#[test]
fn a_write_that_does_not_count_neither_hides_nor_is_kept() {
    let out = vec![w("A:1", "x", 1, "field:getter"), w("A:1", "x", 2, "person"), w("B:1", "x", 3, "person")];
    assert_eq!(last_of_each(&out, derived), vec![true, false, false], "the person's later write is not a derived one: the getter's stays the last of the derived");
}

#[test]
fn a_batch_of_a_rebuilds_size_is_not_quadratic() {
    // 40,000 distinct properties and 40,000 repeats of them: a scan of every later write per write is about 3 x 10^9 comparisons (tens of seconds); one pass is milliseconds
    let mut out = Vec::new();
    for i in 0..40_000 { out.push(w(&format!("Thing:{i}"), "summary", 1, "field:rebuild")); }
    for i in 0..40_000 { out.push(w(&format!("Thing:{i}"), "summary", 2, "field:getter")); }
    let t = Instant::now();
    let keep = last_of_each(&out, derived);
    let took = t.elapsed();
    assert_eq!(keep.iter().filter(|k| **k).count(), 40_000);
    assert!(took.as_secs_f64() < 2.0, "took {took:?}: the batch was scanned pair by pair");
}
