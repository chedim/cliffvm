//! The uncovered getters (docs/field-as-derivation.md): the SINKS of the read graph — declared getters no other getter and no
//! setter reads. The reactive loop is to react to these (a derivation nothing consumes), replacing the raw change feed.
use cliffvm::fields::Fields;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

#[test]
fn uncovered_getters_are_the_unread_sinks() {
    let mut f = Fields::goalgraph();
    let pack = "PACK u 1\nA.x getter: 1\nA.y getter: this.x\nA.z getter: 2\nA.q getter: 3\nA.w on-setter read_q:\n  this.p = this.q\n";
    f.set_pack("u", pack).unwrap();
    let u = f.uncovered_getters();
    assert!(u.contains(&("A".to_string(), "y".to_string())), "y reads x, nothing reads y: {u:?}");
    assert!(u.contains(&("A".to_string(), "z".to_string())), "nothing reads z: {u:?}");
    assert!(!u.contains(&("A".to_string(), "x".to_string())), "x is read by y: {u:?}");
    assert!(!u.contains(&("A".to_string(), "q".to_string())), "q is read by the setter (a setter covers too): {u:?}");
}

#[test]
fn a_getters_fallback_arm_does_not_cover_itself() {
    // `A.f getter: this.f` reads its own name (the fallback arm): that is not a reader, so f stays uncovered
    let mut f = Fields::goalgraph();
    f.set_pack("u", "PACK u 1\nA.f getter: this.f\n").unwrap();
    assert!(f.uncovered_getters().contains(&("A".to_string(), "f".to_string())));
}

fn seat() -> Host { let mut o = Options::new(None); o.effects = false; Host::open(o).unwrap() }
fn seat_derive() -> Host { let mut o = Options::new(None); o.effects = false; o.derivation = true; Host::open(o).unwrap() }
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn an_uncovered_getter_that_reevaluates_is_a_signal() {
    let h = seat();
    h.load_pack("s", "PACK s 1\nPROP A.n: number\nA.x getter: this.n\nA.y getter: this.x\n").unwrap();
    h.born("A:1", "A", props(json!({"n": 1})), "person");
    h.rebuild();
    let sig = h.signals(0);
    assert!(sig.iter().any(|s| s["eid"] == json!("A:1") && s["prop"] == json!("y") && s["value"] == json!(1)), "the sink is reported (baseline): {sig:?}");
    assert!(!sig.iter().any(|s| s["prop"] == json!("x")), "x is covered by y: no signal: {sig:?}");
    h.write("A:1", "n", json!(2), "person");
    let last = h.signals(0).into_iter().last().unwrap_or(J::Null);
    assert_eq!((last["prop"].clone(), last["value"].clone()), (json!("y"), json!(2)), "the sink reevaluated to 2: a signal");
}

#[test]
fn signals_are_coalesced_by_getter_so_a_replay_never_carries_stale_values() {
    // An uncovered getter is a LATEST-VALUE notification: however many times it reevaluates, a (re)subscribe from 0 gets ONE signal per getter, the newest value. So a peer that reconnects (a
    // reactor restart) does not re-see old values -- which re-queued OLD chat messages to the mind ("older messages go to the loop").
    let h = seat();
    h.load_pack("s", "PACK s 1\nPROP A.n: number\nA.x getter: this.n\nA.y getter: this.x\n").unwrap();
    h.born("A:1", "A", props(json!({"n": 1})), "person");
    h.rebuild();
    for n in 2..=6 { h.write("A:1", "n", json!(n), "person"); }
    let sig = h.signals(0);
    let ys: Vec<&J> = sig.iter().filter(|s| s["eid"] == json!("A:1") && s["prop"] == json!("y")).collect();
    assert_eq!(ys.len(), 1, "the feed keeps only the NEWEST signal per getter, never the whole history: {sig:?}");
    assert_eq!(ys[0]["value"], json!(6), "and it is the latest value: {sig:?}");
}

#[test]
fn a_signal_carries_its_cause_the_round_origin_writer() {
    let h = seat();
    h.load_pack("s", "PACK s 1\nPROP A.n: number\nA.x getter: this.n\nA.y getter: this.x\n").unwrap();
    h.born("A:1", "A", props(json!({"n": 1})), "person");
    h.rebuild();
    let since = h.signals(0).iter().map(|s| s["seq"].as_i64().unwrap_or(0)).max().unwrap_or(0);
    h.write("A:1", "n", json!(2), "link:react");   // a peer's write: the round's cause
    let last = h.signals(since).into_iter().last().unwrap_or(J::Null);
    assert_eq!(last["prop"], json!("y"), "the sink reevaluated: {last:?}");
    assert_eq!(last["by"], json!("link:react"), "the signal names the round-origin writer (so a mind ignores its own causes): {last:?}");
}

#[test]
fn a_births_signal_carries_the_births_writer() {
    let h = seat();
    h.load_pack("s", "PACK s 1\nBox.d getter: this.v\n").unwrap();
    h.rebuild();
    h.born("Box:1", "Box", props(json!({"v": 7})), "link:react");
    let sig = h.signals(0);
    let s = sig.iter().find(|s| s["eid"] == json!("Box:1") && s["prop"] == json!("d")).expect("the birth signaled");
    assert_eq!(s["value"], json!(7));
    assert_eq!(s["by"], json!("link:react"), "a birth round carries the birth's writer (so a mind ignores its own births): {s:?}");
}

#[test]
fn a_getter_that_becomes_uncovered_is_signaled() {
    let h = seat();
    h.load_pack("s1", "PACK s1 1\nA.x getter: 1\nA.y getter: this.x\n").unwrap();
    h.born("A:1", "A", props(json!({})), "person");
    h.rebuild();
    assert!(!h.signals(0).iter().any(|s| s["prop"] == json!("x")), "x is covered while y reads it");
    let since = h.signals(0).iter().map(|s| s["seq"].as_i64().unwrap_or(0)).max().unwrap_or(0);
    h.load_pack("s1", "PACK s1 1\nA.x getter: 1\n").unwrap();   // reload drops y: x loses its reader
    h.pump();                                                   // a drain flushes the newly-uncovered signal
    assert!(h.signals(since).iter().any(|s| s["prop"] == json!("x")), "x became uncovered: {:?}", h.signals(since));
}

#[test]
fn an_engine_provided_value_reads_as_a_getter() {
    let h = seat_derive();
    h.provide("C:1", "out", json!(42));   // the engine provides C:1.out over a port
    h.load_pack("p", "PACK p 1\nC.v getter: this.out\n").unwrap();
    h.born("C:1", "C", props(json!({})), "person");
    h.rebuild();
    assert_eq!(h.get("C:1", "v"), json!(42), "the getter reads the engine-provided port value, with no data cell");
}

#[test]
fn boot_facts_are_engine_provided_under_derive() {
    use cliffvm::host::boot_started;
    let h = seat_derive();
    let mut facts = Map::new();
    facts.insert("seat_name".into(), json!("Memo"));
    boot_started(&h, &facts, true);
    h.load_pack("c", "PACK c 1\nPROP Boot.seat_name: text\nBoot.n getter: this.seat_name\nBoot.f getter: this.facts\n").unwrap();
    h.rebuild();
    assert_eq!(h.get("Boot:seat", "n"), json!("Memo"), "a boot fact is an engine-provided port value, not a data cell");
    assert_eq!(h.get("Boot:seat", "f")["seat_name"], json!("Memo"));
}

#[test]
fn an_env_var_provided_before_load_reads_as_a_getter() {
    // the engine provides the value FIRST (as boot must), then the pack loads and its getter reads it
    let h = seat_derive();
    h.provide("Environment:host", "HOME", json!("/home/x"));
    h.load_pack("env", "PACK env 1\nRESIDENT Environment\nEnvironment.k getter: this.HOME\n").unwrap();
    h.born("Environment:host", "Environment", Map::new(), "host:environment");
    h.rebuild();
    assert_eq!(h.get("Environment:host", "k"), json!("/home/x"), "an env var is an engine-provided port value");
}
