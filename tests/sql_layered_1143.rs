//! A getter whose top layer is a gate (`WHEN gate != True: None`, no ELSE) over a lower layer that asks `sql()` (#1143): while the gate is closed the lower layer is not asked; when it opens the query is asked
//! and its answer arrives. The seat's boot sweep of the last run's page roots is exactly this (`Boot.old_vms`, packs/link.c1f, under the test pack's gate in `chat_peer_1143`).
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::time::{Duration, Instant};

fn tmpfile(tag: &str) -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("sqllayer-{tag}-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
fn settled(h: &Host, eid: &str, prop: &str) -> J {
    let t = Instant::now();
    loop {
        h.pump();
        let v = h.get(eid, prop);
        if v != J::Null || t.elapsed() > Duration::from_secs(5) { return v; }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_gate_layer_over_a_getter_that_asks_sql_lets_the_answer_through_when_it_opens() {
    let mut o = Options::new(Some(tmpfile("gate")));
    o.effects = true;
    let h = Host::open(o).unwrap();
    h.load_pack("base", "PACK base 1\nPROP Box.on: number\nPROP Gate.open: bool\nBox.rows getter: sql('SELECT ? AS n', 7) if this.on != None else None\n").unwrap();
    h.load_pack("gate", "PACK gate 1\nIMPORT base 1\nGate.kind getter: 'gate'\nBox.rows getter:\n  WHEN ${'Gate:g'}['open'] != True: None\n").unwrap();
    h.rebuild();
    h.born("Box:0", "Box", json!({"on": 1}).as_object().unwrap().clone(), "person");
    h.pump();
    assert_eq!(h.get("Box:0", "rows"), J::Null, "the gate is closed: nothing is asked, nothing is read");
    h.born("Gate:g", "Gate", Default::default(), "person");
    h.write("Gate:g", "open", json!(true), "person");
    let v = settled(&h, "Box:0", "rows");
    assert_eq!(v, json!([{"n": 7}]), "the gate is open: the lower layer's query is asked and its answer is the getter's value");
}
