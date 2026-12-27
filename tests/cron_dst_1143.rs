//! `cron_next` across a change of the clock (#1143): zone Europe/Berlin, which went from 02:00 to 03:00 on 2026-03-29 and back from 03:00 to 02:00 on 2026-10-25. The rule is the cron pack's:
//! a day matches by its local calendar, and the wall time is converted with the zone's offset at the local NOON of that day (for the day of the next minute, at that minute).
use cliffvm::host::{Host, Options};
use serde_json::json;

extern "C" { fn tzset(); }
fn zone() { static ONCE: std::sync::Once = std::sync::Once::new(); ONCE.call_once(|| { std::env::set_var("TZ", "Europe/Berlin"); unsafe { tzset(); } }); }
fn next(s: &str, after: f64) -> Option<f64> {
    zone();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("cn", "PACK cn 1\nBox.v getter: cron_next(this.s, this.a)\n").unwrap();
    h.rebuild();
    h.born("Box:1", "Box", json!({"s": s, "a": after}).as_object().unwrap().clone(), "person");
    h.pump();
    h.get("Box:1", "v").as_f64()
}
// 2026-03-28 12:00 UTC = 13:00 CET; 2026-10-24 12:00 UTC = 14:00 CEST
const MAR28_NOON_UTC: f64 = 1774699200.0;
const OCT24_NOON_UTC: f64 = 1790251200.0;

#[test]
fn an_ordinary_time_on_a_change_day_is_read_with_that_days_offset() {
    // after 2026-03-28 13:00 CET: 09:00 on the 29th (CEST, UTC+2) is 07:00 UTC
    assert_eq!(next("0 9 * * *", MAR28_NOON_UTC), Some(1774767600.0));   // 2026-03-29 07:00 UTC
    // after 2026-10-24 14:00 CEST: 09:00 on the 25th (CET, UTC+1) is 08:00 UTC
    assert_eq!(next("0 9 * * *", OCT24_NOON_UTC), Some(1790323200.0));   // 2026-10-25 08:00 UTC
}

#[test]
fn a_time_the_clock_skips_takes_the_offset_of_noon_and_a_time_that_repeats_is_read_once() {
    // 02:30 on 2026-03-29 does not exist. The noon offset (CEST, +2) puts it at 00:30 UTC, which the clock calls 01:30 CET: the instant before the gap, not after it.
    assert_eq!(next("30 2 * * *", MAR28_NOON_UTC), Some(1774744200.0));   // 2026-03-29 00:30 UTC
    // 02:30 on 2026-10-25 happens twice (00:30 UTC and 01:30 UTC). The noon offset (CET, +1) reads it once, the second time: 01:30 UTC.
    assert_eq!(next("30 2 * * *", OCT24_NOON_UTC), Some(1790299800.0));   // 2026-10-25 01:30 UTC
}
