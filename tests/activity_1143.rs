//! Activity (#1143): the VM counts, per WINDOW and per (kind, entity, property), the getter and setter runs in a bounded table; the host tells
//! it to `Activity:main`. What it shows is REAL: the counts are the engine's own, the cutoff folds the least active keys into `other` with their
//! true totals, and `sum(rows) + other == everything counted`. A getter read that hits its cache runs nothing and is not counted.
use cliffvm::fields::Fields;
use cliffvm::stats::{self, ActTable, Consumer, ACT_FULL, ACT_HOLD_S, ACT_PUBLISH, KIND_GETTER, KIND_SETTER};
use cliffvm::vm::{Core, Host, Write};
use serde_json::{json, Value as J};
use std::sync::Mutex;

// the engine tests share the process's one table and `global_activity_take` empties it: one at a time
static ONE: Mutex<()> = Mutex::new(());

struct H;
impl Host for H {
    fn resolve(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn resolve_exact(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}

fn world(cls: &str, pack: &str, eids: &[&str]) -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack(pack.split_whitespace().nth(1).unwrap(), pack).unwrap();
    let mut c = Core::new();
    for e in eids { c.load((*e).into(), cls.into(), json!({"w": 1}).as_object().unwrap().clone(), None, 0.0); }
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}
fn poke(c: &mut Core, f: &mut Fields, seq: &mut i64, eid: &str, prop: &str, v: i64, now: f64) {
    *seq += 1;
    let w = Write { eid: eid.into(), prop: prop.into(), new: json!(v), old: J::Null, writer: "person".into(), chain: json!({}), seq: *seq };
    c.hear(w.clone(), None, now);
    f.react(c, &H, w, now, seq);
}
fn n_of(w: &stats::ActWindow, kind: &str, eid: &str, prop: &str) -> u64 {
    w.rows.iter().find(|r| r.kind == kind && r.eid == eid && r.prop == prop).map_or(0, |r| r.calls)
}

#[test]
fn a_getter_run_is_counted_under_its_entity_and_a_cache_hit_is_not() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    stats::set_on(true);
    stats::set_activity_on(true);
    let (mut c, mut f, mut seq) = world("ActA", "PACK aa 1\nActA.dbl getter: this.w * 2\n", &["ActA:one", "ActA:two"]);
    let _ = stats::global_activity_take();
    for i in 0..6 { poke(&mut c, &mut f, &mut seq, "ActA:one", "w", 10 + i, 2.0 + i as f64); }
    // a write that does not change what `dbl` reads: no run
    poke(&mut c, &mut f, &mut seq, "ActA:two", "other", 5, 20.0);
    let w = stats::global_activity_take();
    assert_eq!(n_of(&w, KIND_GETTER, "ActA:one", "dbl"), 6, "one run per input change, under the entity that ran");
    assert_eq!(n_of(&w, KIND_GETTER, "ActA:two", "dbl"), 0, "the other entity ran nothing: no row, no cache hit counted");
}

#[test]
fn a_setter_firing_is_counted_under_the_entity_it_fired_on() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    stats::set_on(true);
    stats::set_activity_on(true);
    let (mut c, mut f, mut seq) = world("ActB", "PACK ab 1\nPROP ActB.z: number\nActB.w on-setter copy:\n  ALWAYS:\n    this.z = this.w + 1\n", &["ActB:one"]);
    let _ = stats::global_activity_take();
    for i in 0..4 { poke(&mut c, &mut f, &mut seq, "ActB:one", "w", 5 + i, 2.0 + i as f64); }
    let w = stats::global_activity_take();
    assert_eq!(n_of(&w, KIND_SETTER, "ActB:one", "w"), 4);
}

#[test]
fn the_window_rolls_and_the_totals_add_up() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    stats::set_on(true);
    stats::set_activity_on(true);
    let (mut c, mut f, mut seq) = world("ActC", "PACK ac 1\nActC.dbl getter: this.w * 2\n", &["ActC:one"]);
    let _ = stats::global_activity_take();
    for i in 0..9 { poke(&mut c, &mut f, &mut seq, "ActC:one", "w", 10 + i, 2.0 + i as f64); }
    let first = stats::global_activity_take();
    assert_eq!(first.total_calls, first.rows.iter().map(|r| r.calls).sum::<u64>() + first.other_calls);
    assert!(first.total_calls >= 9);
    let second = stats::global_activity_take();
    assert_eq!(second.total_calls, 0, "the window starts at zero");
    assert!(second.rows.is_empty() && second.other_calls == 0);
}

// THE CUTOFF: more distinct keys than the table holds. The busiest keys stay, with their true counts; everything cut is in `other` with its true
// totals, so rows + other is exactly what ran.
#[test]
fn over_the_bound_the_top_rows_are_the_busiest_real_ones_and_nothing_is_lost() {
    let mut t = ActTable::new();
    let mut truth: u64 = 0; let mut truth_ns: u64 = 0;
    // 20 hot keys, 50..=69 runs each (ns = 3 per run), first
    for k in 0..20u64 { for _ in 0..(50 + k) { t.record(KIND_GETTER, &format!("Hot:{k:02}"), "p", 3); truth += 1; truth_ns += 3; } }
    // then a flood of distinct keys, each run 1..=3 times: three times the bound
    let flood = ACT_FULL * 3;
    for k in 0..flood { for _ in 0..(1 + k % 3) { t.record(KIND_SETTER, &format!("Cold:{k:05}"), "q", 1); truth += 1; truth_ns += 1; } }
    let w = t.take_window();
    assert!(w.rows.len() <= ACT_FULL, "the table is bounded: {} rows", w.rows.len());
    assert_eq!(w.total_calls, truth, "the total is everything that ran");
    assert_eq!(w.rows.iter().map(|r| r.calls).sum::<u64>() + w.other_calls, truth, "rows + other is exactly what ran");
    assert_eq!(w.rows.iter().map(|r| r.ns).sum::<u64>() + w.other_ns, truth_ns, "and the time adds up the same");
    // the top rows are exactly the highest-count real ones, most runs first, with their true counts
    for (i, r) in w.rows.iter().take(20).enumerate() {
        let k = 19 - i as u64;
        assert_eq!(r.eid, format!("Hot:{k:02}"));
        assert_eq!(r.calls, 50 + k, "a busy key keeps its true count");
    }
    assert!(w.other_calls > 0, "the cut keys are collapsed into `other`, not dropped");
}

// THE PUBLISHED CUT: the list the host publishes is the top `ACT_PUBLISH` by runs; the rest folds into `other` with its true totals.
#[test]
fn the_published_rows_are_the_true_top_and_the_rest_is_in_other() {
    let mut t = ActTable::new();
    let n = ACT_PUBLISH + 300;
    let mut truth = 0u64;
    for k in 0..n { for _ in 0..(1 + k as u64) { t.record(KIND_GETTER, &format!("E:{k:04}"), "p", 2); truth += 1; } }
    let mut w = t.take_window();
    assert!(w.rows.len() > ACT_PUBLISH, "the table held more than the published bound");
    w.cut(ACT_PUBLISH);
    assert_eq!(w.rows.len(), ACT_PUBLISH);
    for (i, r) in w.rows.iter().enumerate() { assert_eq!(r.eid, format!("E:{:04}", n - 1 - i), "the true top, most runs first"); }
    assert_eq!(w.rows.iter().map(|r| r.calls).sum::<u64>() + w.other_calls, truth, "rows + other is the total");
    assert_eq!(w.rows.iter().map(|r| r.ns).sum::<u64>() + w.other_ns, 2 * truth);
    assert_eq!(w.total_calls, truth);
}

// PAUSED WHEN UNREAD: with nothing reading it, the table stays empty (one flag test per run); a read starts it; the hold time ends it; a read resumes it.
#[test]
fn nothing_is_counted_while_nothing_reads_it() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    stats::set_on(true);
    stats::set_activity_on(false);
    let (mut c, mut f, mut seq) = world("ActP", "PACK ap 1\nActP.dbl getter: this.w * 2\n", &["ActP:one"]);
    stats::set_activity_on(true); let _ = stats::global_activity_take(); stats::set_activity_on(false);
    for i in 0..5 { poke(&mut c, &mut f, &mut seq, "ActP:one", "w", 10 + i, 2.0 + i as f64); }
    let w = stats::global_activity_take();
    assert_eq!((w.total_calls, w.rows.len()), (0, 0), "unread: the table stays empty");
    stats::set_activity_on(true);
    for i in 0..3 { poke(&mut c, &mut f, &mut seq, "ActP:one", "w", 40 + i, 20.0 + i as f64); }
    assert_eq!(n_of(&stats::global_activity_take(), KIND_GETTER, "ActP:one", "dbl"), 3, "read: it counts");
}

#[test]
fn the_consumer_holds_for_the_hold_time_then_pauses_and_a_read_resumes() {
    let mut c = Consumer::default();
    assert!(!c.active(0.0), "never read: paused");
    c.read(10.0);
    assert!(c.active(10.0) && c.active(10.0 + ACT_HOLD_S - 0.1), "within the hold time it counts");
    assert!(!c.active(10.0 + ACT_HOLD_S + 0.1), "after the hold time it pauses");
    c.read(30.0);
    assert!(c.active(30.5), "the next read resumes it");
}

// THE READ IS THE SIGNAL: a getter that reads an entity is a reader of it, in the engine's own input records.
#[test]
fn a_getter_that_reads_an_entity_is_a_consumer_of_it() {
    let pack = "PACK ar 1\nActR.d getter: (${this.up}['w'] + 1) if this.up != None else 0\n";
    let mut f = Fields::goalgraph();
    f.set_pack("ar", pack).unwrap();
    let mut c = Core::new();
    c.load("ActR:src".into(), "ActR".into(), json!({"w": 3}).as_object().unwrap().clone(), None, 0.0);
    c.load("ActR:rd".into(), "ActR".into(), json!({"up": {"$ref": "ActR:src"}}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert_eq!(c.docs["ActR:rd"].props["d"], json!(4), "the getter ran and read the entity");
    assert!(f.reads_props_of("ActR:src", &["w"]), "something reads its data");
    assert!(!f.reads_props_of("ActR:none", &["w"]));
}

// ... but a read of the IDENTITY (`eid`, `cls`, `parents`: what a class check or a listing reads of every entity) is not a read of what it holds.
#[test]
fn a_getter_that_reads_only_the_identity_of_an_entity_is_not_a_consumer_of_its_data() {
    let pack = "PACK am 1\nActM.c getter: ${this.up}['cls']\nActM.p getter: ${this.up}['parents']\nActM.i getter: ${this.up}['eid']\n";
    let mut f = Fields::goalgraph();
    f.set_pack("am", pack).unwrap();
    let mut c = Core::new();
    c.load("ActM:src".into(), "ActM".into(), json!({"w": 3}).as_object().unwrap().clone(), None, 0.0);
    c.load("ActM:rd".into(), "ActM".into(), json!({"up": {"$ref": "ActM:src"}}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert!(!f.reads_props_of("ActM:src", &["w"]), "its identity was read, not its data");
}

#[test]
#[ignore]
fn activity_overhead_report() {
    let (mut c, mut f, mut seq) = world("ActO", "PACK ao 1\nActO.dbl getter: this.w * 2\n", &["ActO:a"]);
    stats::set_on(true);
    let n = 200_000;
    for on in [false, true, false, true] {
        stats::set_activity_on(on);
        let t = std::time::Instant::now();
        for i in 0..n { poke(&mut c, &mut f, &mut seq, "ActO:a", "w", i, 2.0 + i as f64); }
        println!("activity {} : {:.0} ns per poke (one getter evaluation each)", if on { "ON " } else { "OFF" }, t.elapsed().as_nanos() as f64 / n as f64);
    }
}
