//! `sql` on a computed property (#1143, operator 2026-11-28): a getter's value is not in the stored row, so `json_extract(body, '$.props.<getter>')` is null for every row and a script waiting on it waits forever
//! (Memo's stuck turn: `$.props.state` of `Vm`). A query that names a getter of a class it asks for (a quoted class name or a string argument) is refused with the way out; stored properties and other classes are untouched.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::time::{Duration, Instant};

fn tmpfile(tag: &str) -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("sqlcomp-{tag}-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
fn seat(extra: &str) -> Host {
    let mut o = Options::new(Some(tmpfile("a")));
    o.effects = true;
    let h = Host::open(o).unwrap();
    h.load_pack("p", &format!("PACK p 1\nPROP Probe.go: number\nVm.state getter: 'connected'\nProbe.r getter: {extra} if this.go != None else None\n")).unwrap();
    h.rebuild();
    h.born("Vm:a", "Vm", json!({"name": "x"}).as_object().unwrap().clone(), "person");
    h.born("Probe:a", "Probe", json!({"go": 1}).as_object().unwrap().clone(), "person");
    h
}
fn settle(h: &Host) -> (J, J) {
    let t = Instant::now();
    loop {
        h.pump();
        let v = h.get("Probe:a", "r");
        let f = h.get("Probe:a", "failed");
        if v != J::Null || f != J::Null || t.elapsed() > Duration::from_secs(4) { return (v, f); }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_query_on_a_getter_of_the_class_it_asks_for_is_refused_with_the_way_out() {
    let h = seat("sql('SELECT k, json_extract(body, \\'$.props.state\\') AS st FROM c_field WHERE cls = ?', 'Vm')");
    let (_, f) = settle(&h);
    let why = f.to_string();
    assert!(why.contains("state") && why.contains("computed") && why.contains("Vm") && why.contains("read the property"), "{why}");
}

#[test]
fn a_quoted_class_in_the_text_counts_as_well() {
    let h = seat("sql('SELECT k, json_extract(body, \\'$.props.state\\') AS st FROM c_field WHERE cls = \\'Vm\\'')");
    let (_, f) = settle(&h);
    assert!(f.to_string().contains("computed"), "{f}");
}

#[test]
fn a_stored_property_and_a_class_without_that_getter_are_not_touched() {
    let h = seat("sql('SELECT k, json_extract(body, \\'$.props.name\\') AS n FROM c_field WHERE cls = ?', 'Vm')");
    let (v, f) = settle(&h);
    assert_eq!(f, J::Null, "{f}");
    assert_eq!(v, json!([{"k": "Vm:a", "n": "x"}]));
    let h = seat("sql('SELECT k, json_extract(body, \\'$.props.state\\') AS st FROM c_field WHERE cls = ?', 'Other')");
    let (v, f) = settle(&h);
    assert_eq!((f, v), (J::Null, json!([])), "state is not a getter of Other");
}
