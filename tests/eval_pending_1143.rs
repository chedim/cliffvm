//! `eval(entity, text)` IS NOT FINAL WHILE A READ IT MADE IS STILL PENDING (#1143, Memo 2026-11-29: an agent's `read` block built a dict around a `sql` that had not answered: `{'query_ok': pins != None, ...}`. The comparison
//! turned the pending null into a plain `false`, the dict was a complete-looking value, the agent took it as its results and reported "the query failed"). Now an evaluation whose text asked an off-engine read that is still
//! waiting is itself waiting, whatever shape the text built around it; a text that already answers `None` while it waits (the pattern `None if rows == None else ...`) is unchanged.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::time::{Duration, Instant};

fn tmpfile(tag: &str) -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("evpend-{tag}-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
fn host(tag: &str) -> Host {
    let mut o = Options::new(Some(tmpfile(tag)));
    o.effects = true;
    let h = Host::open(o).unwrap();
    h.load_pack("ep", "PACK ep 1\nPROP Box.read: text\nBox.out getter: eval(this, this.read) if this.read != None else None\n").unwrap();
    h.rebuild();
    h
}
/// the birth round only (no pump): the getter has been computed once, the queries are out
fn born(h: &Host, text: &str) {
    h.born("Box:0", "Box", json!({"read": text}).as_object().unwrap().clone(), "person");
}
fn settled(h: &Host) -> J {
    let t = Instant::now();
    loop {
        h.pump();
        let v = h.get("Box:0", "out");
        if v != J::Null || t.elapsed() > Duration::from_secs(5) { return v; }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_dict_built_around_a_pending_query_is_not_the_value_until_the_rows_land() {
    let h = host("dict");
    // the planner's mistake: the test of the lookup is INSIDE the value
    born(&h, "q = sql('SELECT ? AS n', 7)\n{'ok': q != None, 'n': None if q == None else head(q, 1)[0]['n']}");
    let first = h.get("Box:0", "out");
    assert!(first == J::Null, "right after the birth round the value is waiting (null), never the premature dict: {first}");
    assert_eq!(settled(&h), json!({"ok": true, "n": 7}), "and the final value is the one with the rows");
}

#[test]
fn the_pattern_that_answers_none_while_it_waits_gives_the_same_value() {
    let h = host("none");
    born(&h, "q = sql('SELECT ? AS n', 7)\nNone if q == None else {'ok': True, 'n': head(q, 1)[0]['n']}");
    assert_eq!(settled(&h), json!({"ok": true, "n": 7}));
}

#[test]
fn a_text_with_no_off_engine_read_is_a_plain_value_at_once() {
    let h = host("plain");
    born(&h, "x = 2\n{'ok': x != None, 'n': x * 3}");
    assert_eq!(h.get("Box:0", "out"), json!({"ok": true, "n": 6}), "nothing was asked, nothing waits");
}
