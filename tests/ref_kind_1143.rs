//! The reference kind and `time` by the type of its argument (#1143, operator 2026-12-27). `ref(<property path>)` yields a reference without reading the property; `ref of <type>` is the
//! declared type that takes one; `time()` is now, `time(<number>)` is MILLISECONDS from now, `time(<text>)` is a small grammar in the seat's local zone, `time(ref(..))` is a property's last change.
use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const PACK: &str = "PACK rk 1\n\
PROP Box.link: ref of number\n\
Box.ms_ahead getter: time(2000)\n\
Box.ms_back getter: time(-5000)\n\
Box.five_ago getter: time('-5s')\n\
Box.ten_on getter: time('+10m')\n\
Box.four_h getter: time('4h')\n\
Box.two_d getter: time('2d')\n\
Box.now_w getter: time('now')\n\
Box.iso getter: localtime(time('2026-12-27T14:30:00'))['clock']\n\
Box.iso_day getter: localtime(time('2026-12-27'))['date'] + ' ' + localtime(time('2026-12-27'))['clock']\n\
Box.iso_sp getter: localtime(time('2026-12-27 09:05'))['clock']\n\
Box.junk getter: time('next tuesday')\n\
Box.bad_a getter: ref(this.n + 1)\n\
Box.bad_b getter: ref(3)\n\
Box.bad_c getter: ref(this)\n\
Box.chg getter: time(ref(this.n))\n";

fn seat(clock: &Arc<AtomicU64>) -> Host {
    let c = clock.clone();
    let mut o = Options::new(None);
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(c.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("rk", PACK).unwrap();
    h.rebuild();
    h.born("Box:a", "Box", json!({"n": 1}).as_object().unwrap().clone(), "person");
    h.pump();
    h
}
fn clock() -> Arc<AtomicU64> { Arc::new(AtomicU64::new(1000.0f64.to_bits())) }
fn failed(h: &Host, getter: &str) -> String { h.snapshot()["Box:a"]["props"]["failed"][getter].to_string() }

#[test]
fn ref_of_a_type_is_a_declared_type_and_a_reference_is_not_stored_yet() {
    let c = clock(); let h = seat(&c);
    h.write("Box:a", "link", json!("Box:a.n"), "person");
    assert_eq!(h.get("Box:a", "link"), J::Null, "a property declared `ref of number` takes no stored value yet (the format is the operator's to decide)");
    assert!(h.get("Box:a", "refused").to_string().contains("ref of number"), "the receipt names the type: {}", h.get("Box:a", "refused"));
    assert!(h.load_pack("rk2", "PACK rk2 1\nPROP Box.l: ref of\n").is_err(), "`ref of` needs a type");
    assert!(h.load_pack("rk3", "PACK rk3 1\nPROP Box.l: ref of nonsense\n").is_err());
}

#[test]
fn ref_needs_a_property_path() {
    let c = clock(); let h = seat(&c);
    for g in ["bad_a", "bad_b", "bad_c"] {
        assert_eq!(h.get("Box:a", g), J::Null, "{g}");
        assert!(failed(&h, g).contains("ref needs a property path"), "{g}: {}", failed(&h, g));
    }
}

#[test]
fn time_of_a_reference_is_the_change_time_and_a_birth_is_the_first_change() {
    let c = clock(); let h = seat(&c);
    assert_eq!(h.get("Box:a", "chg"), json!(1000.0));
}

#[test]
fn time_of_a_number_is_milliseconds_from_now_and_the_result_is_seconds() {
    let c = clock(); let h = seat(&c);
    assert_eq!(h.get("Box:a", "ms_ahead"), json!(1002.0));
    assert_eq!(h.get("Box:a", "ms_back"), json!(995.0));
    c.store(2000.0f64.to_bits(), Ordering::Relaxed);
    h.tick();
    assert_eq!(h.get("Box:a", "ms_back"), json!(1995.0), "it reads now: computed again at the tick");
}

#[test]
fn time_of_a_text_is_now_a_duration_from_now_or_an_iso_time_in_the_local_zone() {
    let c = clock(); let h = seat(&c);
    assert_eq!(h.get("Box:a", "now_w"), json!(1000.0));
    assert_eq!(h.get("Box:a", "five_ago"), json!(995.0));
    assert_eq!(h.get("Box:a", "ten_on"), json!(1600.0));
    assert_eq!(h.get("Box:a", "four_h"), json!(1000.0 + 4.0 * 3600.0), "an unsigned duration is from now");
    assert_eq!(h.get("Box:a", "two_d"), json!(1000.0 + 2.0 * 86400.0));
    assert_eq!(h.get("Box:a", "iso"), json!("14:30"), "read back through the local calendar");
    assert_eq!(h.get("Box:a", "iso_day"), json!("2026-12-27 00:00"));
    assert_eq!(h.get("Box:a", "iso_sp"), json!("09:05"));
}

#[test]
fn a_text_outside_the_grammar_is_refused_and_the_reason_says_what_is_accepted() {
    let c = clock(); let h = seat(&c);
    assert_eq!(h.get("Box:a", "junk"), J::Null);
    let r = failed(&h, "junk");
    assert!(r.contains("now") && r.contains("5s") && r.contains("2026-12-27"), "{r}");
}
