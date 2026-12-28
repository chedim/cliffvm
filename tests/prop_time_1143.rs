//! A getter reads WHEN a property last changed (#1143, operator 2026-12-27): `time(ref(<entity>.<prop>))`, the epoch time of the last change of the VALUE of `<prop>`
//! (a write of the same value is no change), for a stored property and for a getter's value; a null that says why while the property never had a value.
//! `time()` is the current time. The clock is injected: nothing sleeps.
use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const PACK: &str = "PACK pt 1\nPROP Note.n: number\nPROP error.n: number\n\
Note.n_t getter: time(ref(this.n))\n\
Note.big getter: this.n > 5\n\
Note.big_t getter: time(ref(this.big))\n\
Note.zz_t getter: time(ref(this.zz))\n\
Note.now_t getter: time()\n\
Note.val_t getter: time(ref(this.n + 1))\n\
Note.zz_why getter: str(why(time(ref(this.zz))))\n";

fn seat(store: Option<&std::path::Path>, clock: &Arc<AtomicU64>) -> Host {
    let c = clock.clone();
    let mut o = Options::new(store.map(|s| s.to_string_lossy().to_string()));
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(c.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("pt", PACK).unwrap();
    h.load_stored_entities();
    h.rebuild();
    h
}
fn at(clock: &Arc<AtomicU64>, t: f64) { clock.store(t.to_bits(), Ordering::Relaxed); }
fn clock() -> Arc<AtomicU64> { Arc::new(AtomicU64::new(1.0f64.to_bits())) }
fn put(h: &Host, c: &Arc<AtomicU64>, t: f64, n: i64) { at(c, t); h.write("Note:a", "n", json!(n), "person"); h.pump(); }
fn story(h: &Host, c: &Arc<AtomicU64>) {
    at(c, 10.0);
    h.born("Note:a", "Note", json!({"n": 1}).as_object().unwrap().clone(), "person");
    h.pump();
    put(h, c, 20.0, 2);
    put(h, c, 30.0, 9);
    put(h, c, 40.0, 9);   // the same value: no change
    put(h, c, 50.0, 10);
}
fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("proptime-{tag}-{}-{}", std::process::id(), common::unique()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
mod common { pub fn unique() -> String { static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0); N.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string() } }

#[test]
fn a_stored_property_reads_the_time_of_its_last_change() {
    let c = clock(); let h = seat(None, &c);
    at(&c, 10.0);
    h.born("Note:a", "Note", json!({"n": 1}).as_object().unwrap().clone(), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "n_t"), json!(10.0), "the birth is the first value");
    put(&h, &c, 20.0, 2);
    assert_eq!(h.get("Note:a", "n_t"), json!(20.0), "the getter reads it again when the property changes");
}

#[test]
fn a_write_of_the_same_value_is_not_a_change() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    put(&h, &c, 60.0, 10);
    assert_eq!(h.get("Note:a", "n_t"), json!(50.0));
}

#[test]
fn a_getters_value_has_the_time_it_flipped() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    assert_eq!(h.get("Note:a", "big"), json!(true));
    assert_eq!(h.get("Note:a", "big_t"), json!(30.0), "false at the birth, true at 30; n = 10 at 50 keeps it true");
}

#[test]
fn a_property_that_never_had_a_value_is_a_null_that_says_so() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    assert_eq!(h.get("Note:a", "zz_t"), J::Null);
    let why = h.get("Note:a", "zz_why");
    assert!(why.as_str().unwrap_or("").contains("zz has never had a value"), "the reason names the property: {why}");
}

#[test]
fn a_replay_gives_the_same_times_as_the_live_run() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    let c2 = clock(); at(&c2, 999.0);
    let r = seat(None, &c2);
    r.replay(&h.journal());
    r.pump();
    for p in ["n_t", "big", "big_t"] { assert_eq!(r.get("Note:a", p), h.get("Note:a", p), "{p}"); }
    assert_eq!(r.get("Note:a", "big_t"), json!(30.0));
}

#[test]
fn a_stored_property_keeps_its_time_through_a_restart() {
    let d = tmp("restart"); let store = d.join("s.sqlite");
    let c = clock();
    { let h = seat(Some(&store), &c); story(&h, &c); }
    let c2 = clock(); at(&c2, 500.0);
    let h = seat(Some(&store), &c2);
    assert_eq!(h.get("Note:a", "n_t"), json!(50.0), "read from the row, not the boot time");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn time_without_an_argument_is_the_current_time_of_the_view() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    at(&c, 77.0);
    h.tick();
    assert_eq!(h.get("Note:a", "now_t"), json!(77.0));
}

#[test]
fn an_argument_that_is_not_a_property_is_refused() {
    let c = clock(); let h = seat(None, &c);
    story(&h, &c);
    assert_eq!(h.get("Note:a", "val_t"), J::Null);
    let why = h.snapshot()["Note:a"]["props"]["failed"].to_string();
    assert!(why.contains("ref needs a property path"), "{why}");
}
