//! The schedule line of a getter or a setter (#1143, operator 2026-12-27): `offset <duration> after <anchor>` and `every <duration>` as the last line of a definition.
//! A definition without one never runs on a clock. The clock is injected: nothing sleeps. A getter's runs are counted by the eval table (`stats`), which is the process's:
//! every test counts its own property name.
#![cfg(feature = "bin")]
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::stats;
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

type Clock = Arc<AtomicU64>;
fn clock() -> Clock { Arc::new(AtomicU64::new(100.0f64.to_bits())) }
fn at(c: &Clock, t: f64) { c.store(t.to_bits(), Ordering::Relaxed); }
fn seat(store: Option<&str>, c: &Clock, pack: &str) -> Host {
    stats::set_on(true);
    let cc = c.clone();
    let mut o = Options::new(store.map(String::from));
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(cc.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("sc", pack).unwrap();
    h.load_stored_entities();
    h.rebuild();
    h
}
fn born(h: &Host, c: &Clock, t: f64, eid: &str, props: J) { at(c, t); h.born(eid, "Note", props.as_object().unwrap().clone(), "person"); h.pump(); }
fn tick_at(h: &Host, c: &Clock, t: f64) { at(c, t); h.tick(); }
fn calls(prop: &str) -> u64 { stats::global_lifetime().iter().filter(|r| r.prop == prop).map(|r| r.calls).sum() }
fn tmpfile(tag: &str) -> String { std::env::temp_dir().join(format!("sched-{tag}-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string() }

fn getter_pack(prop: &str, line: &str) -> String { format!("PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_ga: number\nPROP Note.fired_gz: number\nPROP Note.fired_gg: number\nPROP Note.fired_sf: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.{prop} getter:\n  this.n\n{line}\nNote.why_{prop} getter: str(why(this.armed_{prop}))\n") }
fn setter_pack(name: &str, line: &str) -> String { format!("PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.go on-setter {name}:\n  ALWAYS:\n    this.runs = (this.runs or 0) + 1\n{line}\nNote.why_{name} getter: str(why(this.armed_{name}))\n") }

#[test]
fn a_getter_with_an_offset_runs_at_the_second_and_not_before() {
    let c = clock(); let h = seat(None, &c, &getter_pack("ga", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    let base = calls("ga");
    assert!(base >= 1, "the birth computes it once");
    for t in [101.0, 102.0, 103.0, 103.9] { tick_at(&h, &c, t); }
    assert_eq!(calls("ga"), base, "not before its second");
    tick_at(&h, &c, 104.0);
    assert_eq!(calls("ga"), base + 1, "at its second it runs");
    for t in [105.0, 120.0, 400.0] { tick_at(&h, &c, t); }
    assert_eq!(calls("ga"), base + 1, "a one-shot runs once");
}

#[test]
fn a_setter_with_an_offset_runs_once_at_the_second() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sa", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    for t in [101.0, 103.0, 103.9] { tick_at(&h, &c, t); }
    assert_eq!(h.get("Note:a", "runs"), J::Null, "not before");
    tick_at(&h, &c, 104.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1), "at its second");
    for t in [105.0, 200.0] { tick_at(&h, &c, t); }
    assert_eq!(h.get("Note:a", "runs"), json!(1), "once");
}

#[test]
fn rewriting_the_definition_arms_it_from_the_new_text() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sb", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    at(&c, 101.0);
    h.load_pack("sc", &setter_pack("sb", "  offset 10s after this.t0")).unwrap();
    h.pump();
    tick_at(&h, &c, 104.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null, "the old second is gone");
    tick_at(&h, &c, 110.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1), "the new one runs");
}

#[test]
fn removing_the_line_disarms_it() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sc1", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    at(&c, 101.0);
    h.load_pack("sc", &setter_pack("sc1", "")).unwrap();
    h.pump();
    for t in [104.0, 500.0] { tick_at(&h, &c, t); }
    assert_eq!(h.get("Note:a", "runs"), J::Null, "a definition without the line never runs on a clock");
}

#[test]
fn an_anchor_that_moves_re_arms_the_definition() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sd", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    at(&c, 103.0);
    h.write("Note:a", "t0", json!(200), "person"); h.pump();
    tick_at(&h, &c, 104.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null, "it follows its anchor");
    tick_at(&h, &c, 203.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null);
    tick_at(&h, &c, 204.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1));
}

#[test]
fn an_anchor_with_no_time_leaves_it_unarmed_and_says_why() {
    let c = clock(); let h = seat(None, &c, &setter_pack("se", "  offset 4s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    tick_at(&h, &c, 1000.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null, "no anchor, no run");
    let why = h.get("Note:a", "why_se");
    assert!(why.as_str().map_or(false, |w| w.contains("t0")), "the reason is readable and names the anchor: {why}");
    at(&c, 1001.0);
    h.write("Note:a", "t0", json!(1002), "person"); h.pump();
    tick_at(&h, &c, 1006.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1), "a time arrives: it arms");
}

#[test]
fn the_anchor_is_any_time_expression() {
    let c = clock();
    let h = seat(None, &c, &setter_pack("sx", "  offset 4s after min(this.t0, this.t1 + 100)"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 500, "t1": 10}));   // min(500, 110) + 4
    tick_at(&h, &c, 113.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null);
    tick_at(&h, &c, 114.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1));
}

#[test]
fn every_runs_on_a_grid_from_its_first_arming_and_skips_the_slots_it_missed() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sf", "  every 10s"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    tick_at(&h, &c, 109.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null);
    tick_at(&h, &c, 110.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1));
    tick_at(&h, &c, 125.0);   // 120 is late: it runs once, the grid goes on at 130
    assert_eq!(h.get("Note:a", "runs"), json!(2));
    tick_at(&h, &c, 129.0);
    assert_eq!(h.get("Note:a", "runs"), json!(2));
    tick_at(&h, &c, 130.0);
    assert_eq!(h.get("Note:a", "runs"), json!(3));
    tick_at(&h, &c, 175.0);   // slots 140 to 170 were missed: one run, nothing caught up, the grid goes on at 180
    assert_eq!(h.get("Note:a", "runs"), json!(4));
    tick_at(&h, &c, 176.0);
    assert_eq!(h.get("Note:a", "runs"), json!(4));
    tick_at(&h, &c, 180.0);
    assert_eq!(h.get("Note:a", "runs"), json!(5));
}

#[test]
fn a_recurring_getter_runs_again_each_time() {
    let c = clock(); let h = seat(None, &c, &getter_pack("gg", "  every 10s"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    let base = calls("gg");
    tick_at(&h, &c, 110.0);
    tick_at(&h, &c, 120.0);
    assert_eq!(calls("gg"), base + 2);
}

#[test]
fn a_cron_string_is_refused_with_the_reason_of_the_one_cron() {
    let c = clock();
    let h = seat(None, &c, "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.x getter: 1\n");
    let e = h.load_pack("sc", &setter_pack("sg", "  every 61 * * * *")).unwrap_err();
    assert!(e.contains("bad cron field minute: 61"), "{e}");
    let e = h.load_pack("sc", &setter_pack("sg", "  every @daily")).unwrap_err();
    assert!(e.contains("the only @-form"), "{e}");
}

#[test]
fn a_cron_string_arms_for_the_next_matching_second_and_again_after_each_fire() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sq", "  every * * * * *"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    assert_eq!(h.next_wake(), Some(120.0));
    tick_at(&h, &c, 119.0);
    assert_eq!(h.get("Note:a", "runs"), J::Null);
    tick_at(&h, &c, 120.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1));
    assert_eq!(h.next_wake(), Some(180.0));
    tick_at(&h, &c, 400.0);   // late: one run, the slots between are skipped, the next is the first minute after now
    assert_eq!(h.get("Note:a", "runs"), json!(2));
    assert_eq!(h.next_wake(), Some(420.0));
}

#[test]
fn a_single_duration_after_every_is_a_grid_and_anything_else_is_a_cron_string() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sy", "  every 90s"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    assert_eq!(h.next_wake(), Some(190.0), "a grid from the first arming, not a minute boundary");
    let c = clock(); let h = seat(None, &c, &setter_pack("sz", "  every @every 90s"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    assert_eq!(h.next_wake(), Some(190.0), "`@every` is a cron string too: after + 90s");
}

#[test]
fn before_is_refused_for_a_getter_and_for_a_setter_with_their_reasons() {
    let c = clock();
    let h = seat(None, &c, "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.x getter: 1\n");
    let e = h.load_pack("sc", &getter_pack("gb", "  offset 4s before this.t0")).unwrap_err();
    assert!(e.contains("reading the past is not built yet"), "{e}");
    let e = h.load_pack("sc", &setter_pack("sb2", "  offset 4s before this.t0")).unwrap_err();
    assert!(e.contains("a setter cannot act in the past"), "{e}");
}

#[test]
fn a_line_that_is_not_the_last_or_not_one_is_refused() {
    let c = clock();
    let h = seat(None, &c, "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.x getter: 1\n");
    let e = h.load_pack("sc", &setter_pack("sh", "  every 5s\n  every 6s")).unwrap_err();
    assert!(e.contains("one schedule line"), "{e}");
    let e = h.load_pack("sc", "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.go on-setter si:\n  ALWAYS:\n    this.a = 1\n  every 5s\n    this.b = 2\n").unwrap_err();
    assert!(e.contains("ends the definition"), "{e}");
    let e = h.load_pack("sc", &setter_pack("sj", "  offset 4x after this.t0")).unwrap_err();
    assert!(e.contains("duration"), "{e}");
}

#[test]
fn a_ring_of_anchors_is_refused_naming_the_ring() {
    let c = clock();
    let h = seat(None, &c, "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.x getter: 1\n");
    let ring = "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.ra getter:\n  1\n  offset 2s after time(ref(this.rb))\nNote.rb getter:\n  2\n  offset 3s after time(ref(this.ra))\n";
    let e = h.load_pack("sc", ring).unwrap_err();
    assert!(e.contains("schedule ring") && e.contains("ra") && e.contains("rb"), "{e}");
    let own = "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.rc getter:\n  1\n  offset 2s after time(ref(this.rc))\n";
    let e = h.load_pack("sc", own).unwrap_err();
    assert!(e.contains("schedule ring") && e.contains("rc"), "{e}");
}

#[test]
fn a_one_shot_that_passed_while_the_seat_was_down_fails_with_its_reason_and_one_that_ran_does_not() {
    let file = tmpfile("down");
    let c = clock();
    let pack = format!("PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.t1: number\nPROP Note.early: number\nPROP Note.fired_ran_early: number\nPROP Note.n: number\nPROP Note.t0: number\nNote.go on-setter ran_early:\n  ALWAYS:\n    this.early = (this.early or 0) + 1\n  offset 4s after this.t0\nNote.go on-setter ran_late:\n  ALWAYS:\n    this.late = (this.late or 0) + 1\n  offset 50s after this.t0\nNote.g_down getter:\n  this.n\n  offset 50s after this.t0\n");
    {
        let h = seat(Some(&file), &c, &pack);
        born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
        tick_at(&h, &c, 104.0);
        assert_eq!(h.get("Note:a", "early"), json!(1));
    }
    let c2 = clock(); at(&c2, 500.0);
    let h = seat(Some(&file), &c2, &pack);
    assert_eq!(h.get("Note:a", "early"), json!(1), "what ran is not failed or run again");
    assert_eq!(h.get("Note:a", "late"), J::Null, "no catch-up");
    let failed = h.get("Note:a", "failed");
    assert!(failed.to_string().contains("its time passed while the seat was down"), "a getter that missed its second fails with the reason: {failed}");
    let refused = h.get("Note:a", "refused");
    assert!(refused.to_string().contains("its time passed while the seat was down"), "a setter that missed its second says so: {refused}");
    tick_at(&h, &c2, 600.0);
    assert_eq!(h.get("Note:a", "late"), J::Null, "and it does not run later");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn a_one_shot_that_ran_is_not_failed_at_the_next_start() {
    let file = tmpfile("ran");
    let c = clock();
    let pack = setter_pack("sr", "  offset 4s after this.t0");
    { let h = seat(Some(&file), &c, &pack); born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100})); tick_at(&h, &c, 104.0); assert_eq!(h.get("Note:a", "runs"), json!(1)); }
    let c2 = clock(); at(&c2, 500.0);
    let h = seat(Some(&file), &c2, &pack);
    assert_eq!(h.get("Note:a", "runs"), json!(1));
    assert_eq!(h.get("Note:a", "refused"), J::Null, "it ran: nothing is said");
    assert_eq!(h.get("Note:a", "failed"), J::Null);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn a_lazy_getter_cannot_be_scheduled() {
    let c = clock();
    let h = seat(None, &c, "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.x getter: 1\n");
    let e = h.load_pack("sc", "PACK sc 1\nPROP Note.fired_sa: number\nPROP Note.fired_sb: number\nPROP Note.fired_sd: number\nPROP Note.fired_se: number\nPROP Note.fired_sf: number\nPROP Note.fired_sl: number\nPROP Note.fired_sr: number\nPROP Note.fired_sw: number\nPROP Note.fired_sx: number\nPROP Note.runs: number\nPROP Note.runs2: number\nPROP Note.fired_sk: number\nPROP Note.fired_sl2: number\nPROP Note.fired_sq: number\nPROP Note.n: number\nPROP Note.t0: number\nPROP Note.t1: number\nNote.lz lazy getter:\n  this.n\n  every 5s\n").unwrap_err();
    assert!(e.contains("lazy"), "{e}");
}

#[test]
fn a_recurring_one_just_arms_for_its_next_time_at_the_start() {
    let file = tmpfile("every");
    let c = clock();
    let pack = setter_pack("sk", "  every 10s");
    { let h = seat(Some(&file), &c, &pack); born(&h, &c, 100.0, "Note:a", json!({"n": 1})); tick_at(&h, &c, 110.0); assert_eq!(h.get("Note:a", "runs"), json!(1)); }
    let c2 = clock(); at(&c2, 1000.0);
    let h = seat(Some(&file), &c2, &pack);
    tick_at(&h, &c2, 1005.0);
    assert_eq!(h.get("Note:a", "runs"), json!(1), "nothing is caught up");
    tick_at(&h, &c2, 1010.0);
    assert_eq!(h.get("Note:a", "runs"), json!(2), "the next time of its grid from the start");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn a_replay_of_the_journal_equals_the_live_run_and_runs_no_timer() {
    let c = clock();
    let pack = format!("{}Note.go on-setter sl2:\n  ALWAYS:\n    this.runs2 = (this.runs2 or 0) + 1\n  every 10s\n", setter_pack("sl", "  offset 4s after this.t0"));
    let h = seat(None, &c, &pack);
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    for t in [104.0, 110.0, 120.0, 125.0] { tick_at(&h, &c, t); }
    assert_eq!(h.get("Note:a", "runs"), json!(1));
    assert_eq!(h.get("Note:a", "runs2"), json!(2));
    let c2 = clock(); at(&c2, 125.0);
    let r = seat(None, &c2, &pack);
    r.replay(&h.journal());
    assert_eq!(r.get("Note:a", "runs"), json!(1), "replay equals live");
    assert_eq!(r.get("Note:a", "runs2"), json!(2));
    assert_eq!(r.journal(), h.journal(), "the journal is the same");
    // nothing fired by itself while replaying, and what had fired is not armed again
    r.tick();
    assert_eq!(r.get("Note:a", "runs"), json!(1));
    assert_eq!(r.get("Note:a", "runs2"), json!(2));
}

#[test]
fn nothing_scheduled_recomputes_per_tick() {
    let c = clock(); let h = seat(None, &c, &getter_pack("gz", "  offset 1000s after this.t0"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    let (g, p) = (calls("gz"), calls("armed_gz"));
    for i in 1..200 { tick_at(&h, &c, 100.0 + i as f64); }
    assert_eq!(calls("gz"), g, "the scheduled getter is not a clock reader");
    assert_eq!(calls("armed_gz"), p, "nor is its planner");
    tick_at(&h, &c, 1100.0);
    assert_eq!(calls("gz"), g + 1);
    assert_eq!(calls("armed_gz"), p);
}

#[test]
fn a_definition_without_a_line_never_runs_on_a_clock() {
    let c = clock(); let h = seat(None, &c, &getter_pack("gn", ""));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    let g = calls("gn");
    for t in [200.0, 5000.0] { tick_at(&h, &c, t); }
    assert_eq!(calls("gn"), g);
    assert_eq!(h.get("Note:a", "armed_gn"), J::Null, "no planner");
}

#[test]
fn the_loop_can_ask_when_to_wake_and_wake_the_definition_without_a_tick() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sw", "  offset 4s after this.t0"));
    assert_eq!(h.next_wake(), None, "nothing armed");
    born(&h, &c, 100.0, "Note:a", json!({"n": 1, "t0": 100}));
    assert_eq!(h.next_wake(), Some(104.0));
    at(&c, 103.0);
    assert!(!h.wake_due(), "not yet");
    at(&c, 104.0);
    assert!(h.wake_due(), "the wake at its second, with no tick");
    assert_eq!(h.get("Note:a", "runs"), json!(1));
    assert_eq!(h.next_wake(), None, "a one-shot is spent");
}

#[test]
fn an_entity_that_is_removed_takes_its_timers() {
    let c = clock(); let h = seat(None, &c, &setter_pack("sv", "  every 5s"));
    born(&h, &c, 100.0, "Note:a", json!({"n": 1}));
    assert_eq!(h.next_wake(), Some(105.0));
    at(&c, 101.0);
    h.write("Note:a", "", J::Null, "person"); h.pump();
    assert_eq!(h.next_wake(), None);
}

/// The cost of a scheduled definition, by hand: `cargo test --release --test schedule_1143 the_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn the_cost_of_a_scheduled_definition() {
    use cliffvm::host::process_rss;
    const N: usize = 20_000;
    let build = |line: &str| {
        let c = clock();
        let h = seat(None, &c, &getter_pack("gc", line));
        let t = std::time::Instant::now();
        for i in 0..N { h.born(&format!("Note:{i}"), "Note", json!({"n": i, "t0": 100}).as_object().unwrap().clone(), "person"); }
        h.pump();
        (h, c, t.elapsed())
    };
    let r0 = process_rss().unwrap();
    let (plain, _c0, t0) = build("");
    let r1 = process_rss().unwrap();
    let (sched, c1, t1) = build("  offset 1000s after this.t0");
    let r2 = process_rss().unwrap();
    let per_def = ((r2 - r1) as f64 - (r1 - r0) as f64) / N as f64;
    println!("{N} entities: plain {:?}, scheduled {:?} to be born; memory per scheduled definition (planner value, its reads, one timer): {per_def:.0} bytes", t0, t1);
    // a tick with nothing due: one look at the earliest second
    at(&c1, 101.0);
    let t = std::time::Instant::now();
    for _ in 0..1000 { sched.tick(); }
    let tick = t.elapsed() / 1000;
    let t = std::time::Instant::now();
    for _ in 0..1000 { plain.tick(); }
    println!("a tick with {N} armed and nothing due: {tick:?}; without any: {:?}", t.elapsed() / 1000);
    // all due at once
    at(&c1, 1200.0);
    let t = std::time::Instant::now();
    sched.tick();
    println!("{N} due in one wake: {:?} ({:?} each)", t.elapsed(), t.elapsed() / N as u32);
}
