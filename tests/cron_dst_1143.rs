//! `cron_next` across a change of the clock (#1143, proposal of the operator's session 12-27, not approved): zone Europe/Berlin, 02:00 -> 03:00 on 2026-03-29 (the transition is 01:00 UTC) and
//! 03:00 -> 02:00 on 2026-10-25 (01:00 UTC). A wall time that does not exist fires at the first instant after the gap, once; one that happens twice fires once, at its first occurrence; the day
//! after a change is ordinary. Every instant below is written in UTC.
use cliffvm::host::{Host, Options};
use serde_json::json;

extern "C" { fn tzset(); }
fn zone() { static ONCE: std::sync::Once = std::sync::Once::new(); ONCE.call_once(|| { std::env::set_var("TZ", "Europe/Berlin"); unsafe { tzset(); } }); }
fn next(s: &str, after: f64) -> Option<f64> {
    zone();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("cn", "PACK cn 1\nPROP Box.a: number\nPROP Box.s: text\nBox.v getter: cron_next(this.s, this.a)\n").unwrap();
    h.rebuild();
    h.born("Box:1", "Box", json!({"s": s, "a": after}).as_object().unwrap().clone(), "person");
    h.pump();
    h.get("Box:1", "v").as_f64()
}
/// the epoch second of a UTC date and time of 2026 (day of the year, 1 = 1 January)
fn utc(month: u32, day: u32, h: i64, m: i64) -> f64 {
    let before: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let doy = before[month as usize - 1] + day as i64;
    (((20454 + doy - 1) * 86400) + h * 3600 + m * 60) as f64   // 2026-01-01 is day 20454
}

#[test]
fn an_ordinary_time_on_a_change_day_is_read_with_that_days_offset() {
    assert_eq!(next("0 9 * * *", utc(3, 28, 12, 0)), Some(utc(3, 29, 7, 0)));    // 09:00 CEST
    assert_eq!(next("0 9 * * *", utc(10, 24, 12, 0)), Some(utc(10, 25, 8, 0)));  // 09:00 CET
}

#[test]
fn a_time_the_clock_skips_fires_once_at_the_first_instant_after_the_gap() {
    let first = next("30 2 * * *", utc(3, 28, 12, 0));
    assert_eq!(first, Some(utc(3, 29, 1, 0)), "03:00 CEST");
    assert_eq!(next("30 2 * * *", first.unwrap()), Some(utc(3, 30, 0, 30)), "the day after: 02:30 CEST, ordinary");
}

#[test]
fn a_time_that_happens_twice_fires_once_at_its_first_occurrence() {
    let first = next("30 2 * * *", utc(10, 24, 12, 0));
    assert_eq!(first, Some(utc(10, 25, 0, 30)), "02:30 CEST, the first");
    assert_eq!(next("30 2 * * *", first.unwrap()), Some(utc(10, 26, 1, 30)), "not again at 01:30 UTC; the day after: 02:30 CET, ordinary");
}

#[test]
fn a_half_hourly_schedule_meets_the_gap_once() {
    let a = next("*/30 * * * *", utc(3, 29, 0, 30)).unwrap();   // 01:30 CET
    assert_eq!(a, utc(3, 29, 1, 0), "02:00 and 02:30 do not exist: 03:00 CEST, once");
    assert_eq!(next("*/30 * * * *", a), Some(utc(3, 29, 1, 30)), "then 03:30");
}

#[test]
fn a_half_hourly_schedule_meets_the_repeated_hour_once() {
    let a = next("*/30 * * * *", utc(10, 25, 0, 15)).unwrap();   // 02:15 CEST
    assert_eq!(a, utc(10, 25, 0, 30), "02:30 CEST");
    assert_eq!(next("*/30 * * * *", a), Some(utc(10, 25, 2, 0)), "the second 02:00 and 02:30 (01:00 and 01:30 UTC) do not fire: 03:00 CET");
}
