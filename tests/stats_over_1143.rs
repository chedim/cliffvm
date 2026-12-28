//! A getter budget the owner sets (#1143): unset = off; set, a getter key whose self time in a window passed it is named on `Stats:over`.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static ONE: Mutex<()> = Mutex::new(());   // the stats table is the process's

fn pack() -> String {
    let items = (0..3000).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    format!("PACK hog 1\nPROP Hog.w: number\nPROP Stats.at: number\nPROP Stats.life_calls: number\nPROP Stats.life_ms: number\nPROP Stats.total_calls: number\nPROP Stats.total_ms: number\nPROP Stats.window_s: number\nRESIDENT Stats\nHog.big getter: this.w + len([x + 1 for x in [{items}]])\nHog.small getter: this.w + 1\n")
}

fn seat(budget: Option<f64>, clock: &Arc<AtomicU64>) -> Host {
    let c = clock.clone();
    let mut o = Options::new(None);
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(c.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("hog", &pack()).unwrap();
    h.rebuild();
    h.enable_stats(10.0);
    if let Some(b) = budget { h.set_eval_budget_ms(b); }
    h.born("Hog:a", "Hog", json!({"w": 1}).as_object().unwrap().clone(), "person");
    h
}
fn at(clock: &Arc<AtomicU64>, t: f64) { clock.store(t.to_bits(), Ordering::Relaxed); }
fn work(h: &Host, clock: &Arc<AtomicU64>, from: f64) {
    for i in 0..5 { at(clock, from + i as f64); h.write("Hog:a", "w", json!(10 + i), "person"); h.get("Hog:a", "big"); h.get("Hog:a", "small"); h.tick(); }
    at(clock, from + 11.0); h.tick();   // the window is over
}

#[test]
fn a_getter_over_the_owners_budget_is_named_on_stats_over() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(1000f64.to_bits()));
    let h = seat(Some(0.5), &clock);
    work(&h, &clock, 1000.0);
    let rows = h.get("Stats:over", "rows");
    let names: Vec<String> = rows.as_array().expect(&format!("rows: {rows}")).iter().map(|r| format!("{}.{}", r["class"].as_str().unwrap(), r["prop"].as_str().unwrap())).collect();
    assert!(names.contains(&"Hog.big".to_string()), "the heavy getter is named: {rows}");
    assert!(!names.contains(&"Hog.small".to_string()), "the light one is not: {rows}");
    assert_eq!(h.get("Stats:over", "budget_ms"), json!(0.5));
}

#[test]
fn a_clean_window_writes_no_rows() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(2000f64.to_bits()));
    let h = seat(Some(1.0e9), &clock);
    work(&h, &clock, 2000.0);
    assert_eq!(h.get("Stats:over", "rows"), json!([]));
}

#[test]
fn with_no_budget_there_is_no_entity() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(3000f64.to_bits()));
    let h = seat(None, &clock);
    work(&h, &clock, 3000.0);
    assert_eq!(h.get("Stats:over", "rows"), json!(null), "unset = off: nothing is born");
}
