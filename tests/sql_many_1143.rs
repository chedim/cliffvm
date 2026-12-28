//! Several `sql()` calls in ONE getter (#1143, operator 2026-11-28: "sql should be reliable no matter how many calls to it are in one block"). An asker (a getter instance) used to hold ONE
//! outstanding query: asking a second cancelled the first, and an answer was consumed by the read that took it, so two queries in one getter asked each other again forever. Now an asker
//! holds every query its latest evaluation asked; each answer stays until an evaluation that has all its answers ends; a query the latest evaluation did not ask is let go.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::time::{Duration, Instant};

fn tmpfile(tag: &str) -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("sqlmany-{tag}-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
fn host(pack: &str, tag: &str) -> Host {
    let mut o = Options::new(Some(tmpfile(tag)));
    o.effects = true;
    let h = Host::open(o).unwrap();
    h.load_pack("sm", pack).unwrap_or_else(|e| panic!("pack refused: {e}"));
    h.rebuild();
    h
}
fn born(h: &Host, eid: &str, props: J) { h.born(eid, eid.split(':').next().unwrap(), props.as_object().unwrap().clone(), "person"); h.pump(); }
/// pump until the getter has a value (queries answer on their own threads), at most 5 s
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
fn two_queries_in_one_getter_both_answer() {
    let h = host("PACK sm 1\nPROP Box.n: number\nBox.both getter:\n  a = sql('SELECT ? AS n', 1)\n  b = sql('SELECT ? AS n', 2)\n  None if a == None or b == None else [head(a, 1)[0]['n'], head(b, 1)[0]['n']]\n", "two");
    born(&h, "Box:0", json!({"n": 0}));
    assert_eq!(settled(&h, "Box:0", "both"), json!([1, 2]), "both answers arrive and the getter has them together");
}

#[test]
fn five_queries_in_one_getter_all_answer() {
    let h = host("PACK sm 1\nPROP Box.n: number\nBox.five getter:\n  a = sql('SELECT ? AS n', 1)\n  b = sql('SELECT ? AS n', 2)\n  c = sql('SELECT ? AS n', 3)\n  d = sql('SELECT ? AS n', 4)\n  e = sql('SELECT ? AS n', 5)\n  None if a == None or b == None or c == None or d == None or e == None else [head(a, 1)[0]['n'], head(b, 1)[0]['n'], head(c, 1)[0]['n'], head(d, 1)[0]['n'], head(e, 1)[0]['n']]\n", "five");
    born(&h, "Box:0", json!({"n": 0}));
    assert_eq!(settled(&h, "Box:0", "five"), json!([1, 2, 3, 4, 5]), "five queries, one getter");
}

#[test]
fn a_getter_that_asks_one_query_still_refreshes_when_its_input_moves() {
    let h = host("PACK sm 1\nPROP Box.n: number\nBox.cnt getter:\n  a = sql('SELECT ? AS n', this.n)\n  None if a == None else head(a, 1)[0]['n']\n", "one");
    born(&h, "Box:0", json!({"n": 7}));
    assert_eq!(settled(&h, "Box:0", "cnt"), json!(7));
    h.write("Box:0", "n", json!(9), "person");
    let t = Instant::now();
    loop { h.pump(); if h.get("Box:0", "cnt") == json!(9) || t.elapsed() > Duration::from_secs(5) { break; } std::thread::sleep(Duration::from_millis(50)); }
    assert_eq!(h.get("Box:0", "cnt"), json!(9), "the input moved: the query asks again and the getter reads the fresh rows");
}

#[test]
fn a_query_the_latest_evaluation_stopped_asking_is_let_go_and_the_new_one_answers() {
    let h = host("PACK sm 1\nPROP Box.n: number\nBox.sw getter:\n  a = sql('SELECT ? AS n', this.n) if this.use_a else sql('SELECT ? AS n', 100)\n  None if a == None else head(a, 1)[0]['n']\nBox.use_a getter: this.n < 5\n", "swap");
    born(&h, "Box:0", json!({"n": 3}));
    assert_eq!(settled(&h, "Box:0", "sw"), json!(3));
    h.write("Box:0", "n", json!(8), "person");
    let t = Instant::now();
    loop { h.pump(); if h.get("Box:0", "sw") == json!(100) || t.elapsed() > Duration::from_secs(5) { break; } std::thread::sleep(Duration::from_millis(50)); }
    assert_eq!(h.get("Box:0", "sw"), json!(100));
}
