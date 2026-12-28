//! Activity pauses when nothing READS it (#1143), through the host's real tick and publish path. A getter that only reads the IDENTITY of the entity
//! (`eid`, `cls`, `parents`: what a class check or a listing reads of every entity) is not a consumer of what it publishes; a getter or an outside read of its DATA is.
//! (Found 2026-12-24: in a seat a standing getter read `Activity:main`'s `cls`/`parents`, the engine took it for a reader, and the table never paused.)
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::stats::{self, ACT_HOLD_S};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

// the activity state is the process's: one test at a time
static ONE: Mutex<()> = Mutex::new(());

fn seat(pack: &str, clock: &Arc<AtomicU64>) -> Host {
    let c = clock.clone();
    let mut o = Options::new(None);
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(c.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("sp", pack).unwrap();
    h.rebuild();
    h.enable_stats(10.0);
    h.enable_activity();
    h.born("Spy:a", "Spy", json!({}).as_object().unwrap().clone(), "person");
    h
}
fn at(clock: &Arc<AtomicU64>, t: f64) { clock.store(t.to_bits(), Ordering::Relaxed); }
/// tick once a second from `from` for `secs` seconds
fn run(h: &Host, clock: &Arc<AtomicU64>, from: f64, secs: u32) {
    for i in 0..=secs { at(clock, from + i as f64); h.tick(); }
}

#[test]
fn a_getter_that_reads_only_the_identity_of_the_entity_is_not_a_consumer() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(1000f64.to_bits()));
    let h = seat("PACK sp 1\nPROP Activity.at: number\nPROP Activity.other: object\nPROP Activity.total_calls: number\nPROP Activity.total_ms: number\nPROP Activity.window_s: number\nPROP Spy.on: number\nPROP Stats.at: number\nPROP Stats.life_calls: number\nPROP Stats.life_ms: number\nPROP Stats.total_calls: number\nPROP Stats.total_ms: number\nPROP Stats.window_s: number\nSpy.k getter: ${'Activity:main'}['cls']\nSpy.p getter: ${'Activity:main'}['parents']\nSpy.i getter: ${'Activity:main'}['eid']\n", &clock);
    h.get("Spy:a", "k"); h.get("Spy:a", "p"); h.get("Spy:a", "i");   // the getters ran: they read the identity of the entity
    run(&h, &clock, 1000.0, 3 * ACT_HOLD_S as u32);
    assert!(!stats::is_activity_on(), "nothing reads what it publishes: it is paused");
}

#[test]
fn an_outside_read_turns_it_on_and_the_hold_time_ends_it() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(2000f64.to_bits()));
    let h = seat("PACK sp 1\nSpy.k getter: ${'Activity:main'}['cls']\n", &clock);
    run(&h, &clock, 2000.0, 3);
    assert!(!stats::is_activity_on(), "unread: paused");
    at(&clock, 2004.0);
    h.get("Activity:main", "at");   // a person reads it
    h.tick();
    assert!(stats::is_activity_on(), "a read turns it on");
    run(&h, &clock, 2004.0, ACT_HOLD_S as u32 - 1);
    assert!(stats::is_activity_on(), "within the hold time it goes on");
    run(&h, &clock, 2004.0 + ACT_HOLD_S, 3);
    assert!(!stats::is_activity_on(), "after the hold time it pauses");
}

#[test]
fn a_getter_that_reads_its_data_is_a_permanent_consumer() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(3000f64.to_bits()));
    let h = seat("PACK sp 1\nSpy.r getter: ${'Activity:main'}['rows']\n", &clock);
    h.get("Spy:a", "r");
    run(&h, &clock, 3000.0, 3 * ACT_HOLD_S as u32);
    assert!(stats::is_activity_on(), "a getter that reads the rows is a reader for as long as it stands");
}

// A read that is over before the host's next tick still counts: the route's request reads the rows while it is answered and is gone a moment later; the signal is taken when the
// getter reads (not sampled from the readers that stand at the tick), or a poll through the route would never turn it on.
#[test]
fn a_getter_that_read_its_data_and_is_gone_before_the_tick_still_turned_it_on() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let clock = Arc::new(AtomicU64::new(4000f64.to_bits()));
    let h = seat("PACK sp 1\nPROP Spy.on: number\nSpy.r getter: ${'Activity:main'}['rows'] if this.on == 1 else None\n", &clock);
    run(&h, &clock, 4000.0, 3);
    assert!(!stats::is_activity_on(), "unread: paused");
    at(&clock, 4004.0);
    h.write("Spy:a", "on", json!(1), "person");
    h.get("Spy:a", "r");              // it read the rows
    h.write("Spy:a", "on", json!(0), "person");
    h.get("Spy:a", "r");              // and it reads nothing now: no reader stands at the tick
    h.tick();
    assert!(stats::is_activity_on(), "the read was seen when it happened");
    run(&h, &clock, 4004.0 + ACT_HOLD_S, 3);
    assert!(!stats::is_activity_on(), "after the hold time it pauses");
}
