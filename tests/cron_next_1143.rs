//! `cron_next(schedule, after)` (#1143, operator 2026-12-27): the one cron. Parity with the cron pack of membrane (`membrane/packs/cron.c1f`): the schedules, the instants and the refusals below are
//! those of `seat-tests/tests/cron_1143.rs` of that repository (`a_bad_schedule_is_refused_with_a_reason_and_never_guessed`, `a_good_schedule_has_no_problem`,
//! `next_is_the_first_matching_minute_strictly_after_now_in_the_local_zone`: the same clock, Monday 2026-11-16 10:30:30 local, zone UTC+2 all year), plus the cases the pack's own rules
//! name (a step that starts at a number, the whole text of a reason, an integer `after`). Where a case is not in that file it says `rule`.
use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};

extern "C" { fn tzset(); }
fn zone() { static ONCE: std::sync::Once = std::sync::Once::new(); ONCE.call_once(|| { std::env::set_var("TZ", "Etc/GMT-2"); unsafe { tzset(); } }); }
const MON: i64 = 20773;          // 2026-11-16, a Monday
fn at(day: i64, h: i64, m: i64) -> f64 { (day * 86400 + h * 3600 + m * 60) as f64 - 7200.0 }
fn t0() -> f64 { at(MON, 10, 30) + 30.0 }

fn host() -> Host {
    zone();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("cn", "PACK cn 1\nPROP Box.a: number\nPROP Box.s: text\nBox.v getter: cron_next(this.s, this.a)\nBox.r getter: str(why(cron_next(this.s, this.a)))\n").unwrap();
    h.rebuild();
    h
}
fn ask(h: &Host, i: usize, s: &str, a: J) -> (J, J) {
    let eid = format!("Box:{i}");
    h.born(&eid, "Box", json!({"s": s, "a": a}).as_object().unwrap().clone(), "person");
    h.pump();
    (h.get(&eid, "v"), h.get(&eid, "r"))
}

#[test]
fn a_bad_schedule_is_null_with_the_reason_of_the_pack() {
    let h = host();
    for (i, (sched, why)) in [
        ("", "needs a schedule"), ("   ", "needs a schedule"), ("* * * *", "5 fields"), ("* * * * * *", "5 fields"), ("61 * * * *", "bad cron field minute: 61"),
        ("*/0 * * * *", "bad cron field minute: */0"), ("5-1 * * * *", "bad cron field minute: 5-1"), ("a * * * *", "bad cron field minute: a"),
        ("* 24 * * *", "bad cron field hour: 24"), ("* * 0 * *", "bad cron field day-of-month: 0"), ("* * * 13 *", "bad cron field month: 13"), ("* * * * 8", "bad cron field day-of-week: 8"),
        ("* * * jan *", "bad cron field month: jan"), ("1,,2 * * * *", "bad cron field minute"), ("1, * * * *", "bad cron field minute"), ("1.5 * * * *", "bad cron field minute: 1.5"),
        ("@daily", "the only @-form"), ("@every", "unknown schedule"), ("@every 0s", "bad @every"), ("@every 5x", "bad @every"), ("@every s", "bad @every"), ("@every 1.5s", "bad @every"),
        ("0 0 31 2 *", "matches no day"),
    ].iter().enumerate() {
        let (v, r) = ask(&h, i, sched, json!(t0()));
        assert!(v.is_null(), "{sched:?}: a refused schedule gives null, got {v}");
        assert!(r.as_str().map_or(false, |t| t.contains(why)), "{sched:?}: wanted a reason with {why:?}, got {r}");
    }
}

#[test]
fn the_reasons_read_the_same_as_the_packs() {
    let h = host();
    assert_eq!(ask(&h, 1, "", json!(0)).1, json!("a Cron needs a schedule: 5 cron fields (minute hour day-of-month month day-of-week) or @every <n><unit>, e.g. */5 * * * * or @every 30s"));
    assert_eq!(ask(&h, 2, "* * * *", json!(0)).1, json!("a cron schedule has 5 fields (minute hour day-of-month month day-of-week), this one has 4: * * * *"));
    assert_eq!(ask(&h, 3, "61 * * * *", json!(0)).1, json!("bad cron field minute: 61 (lists 1,2 ranges 1-5 steps */5 or *; minute 0-59, hour 0-23, day-of-month 1-31, month 1-12, day-of-week 0-7)"));
    assert_eq!(ask(&h, 4, "@daily", json!(0)).1, json!("unknown schedule @daily: the only @-form is @every <n><unit> (unit s, m, h or d), e.g. @every 30s"));
    assert_eq!(ask(&h, 5, "@every 5x", json!(0)).1, json!("bad @every 5x: write a whole number above 0 and a unit s, m, h or d, e.g. @every 30s"));
    assert_eq!(ask(&h, 6, "0 0 31 2 *", json!(0)).1, json!("this schedule matches no day within about 4 years (a date like 31 Feb never comes): 0 0 31 2 *"));
}

#[test]
fn the_next_second_is_the_first_matching_minute_strictly_after() {
    let h = host();
    let w = |d: i64, hh: i64, m: i64| at(d, hh, m);
    for (i, (sched, want)) in [
        ("* * * * *", w(MON, 10, 31)), ("*/15 * * * *", w(MON, 10, 45)), ("31 10 * * *", w(MON, 10, 31)),
        ("30 10 * * *", w(MON + 1, 10, 30)),
        ("0 9 * * *", w(MON + 1, 9, 0)), ("0 9 * * 1-5", w(MON + 1, 9, 0)), ("0 9 * * 6", w(MON + 5, 9, 0)),
        ("0 8 * * 7", w(MON + 6, 8, 0)), ("0 8 * * 0", w(MON + 6, 8, 0)),
        ("0 0 1 * *", w(MON + 15, 0, 0)), ("0 12 31 * *", w(MON + 45, 12, 0)),
        ("0 0 13 * 5", w(MON + 4, 0, 0)), ("0 0 13 * *", w(MON + 27, 0, 0)), ("0 0 * * 5", w(MON + 4, 0, 0)),
        ("0 0 29 2 *", w(MON + 470, 0, 0)),
        ("10-40/10 11 * * *", w(MON, 11, 10)), ("0 */6 * * *", w(MON, 12, 0)), ("0 0 1 1,7 *", w(MON + 46, 0, 0)),
        ("5/10 * * * *", w(MON, 10, 35)),                          // rule: a step on a number runs to the end of the field
        ("  0 9 * * *  ", w(MON + 1, 9, 0)),                       // rule: the text is stripped
        ("@every 90s", t0() + 90.0), ("@every 2h", t0() + 7200.0), ("@every 1d", t0() + 86400.0), ("@every 1s", t0() + 1.0),
    ].iter().enumerate() {
        let (v, r) = ask(&h, i, sched, json!(t0()));
        assert_eq!(v.as_f64(), Some(*want), "{sched:?} (reason: {r})");
    }
}

#[test]
fn an_integer_after_gives_an_integer() {
    let h = host();
    assert_eq!(ask(&h, 1, "@every 5s", json!(100)).0, json!(105));
    assert_eq!(ask(&h, 2, "* * * * *", json!(100)).0, json!(120));
}

#[test]
fn a_null_in_is_a_null_out() {
    let h = host();
    assert!(ask(&h, 1, "* * * * *", J::Null).0.is_null());
}
