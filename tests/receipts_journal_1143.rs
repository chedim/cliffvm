//! A driver's RECEIPT is an observation, so it is in the journal (#1143, operator 2026-12-27; DOC-CHANGES-receipts.md): `<verb>_result` / `<verb>_rc` of every driver verb
//! (`drivers::VERBS`) is journalled with its time and the writer `host:driver:<verb>`; a replay (no effects) applies it and re-derives what setters did with it, so a replay equals the
//! live state INCLUDING the receipts. A refusal (`driver:refused`) is the engine's own answer to the write, derived again by a replay: not journalled. A journal an older cliffvm wrote
//! has no receipts and replays as before.
mod common;

use cliffvm::host::{is_outside, Host, Line, Options};
use serde_json::{json, Map, Value as J};
use std::collections::BTreeMap;

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn store() -> String {
    std::env::temp_dir().join(format!("receipts-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string()
}

/// `Store.run` is the one driver verb of a stored class here; `again` runs a second statement when the first one's receipt arrives (a setter that reacts to a receipt and asks an effect),
/// `ran` counts how many times a receipt reached a setter (the setter that runs twice is the bug this file watches for).
const PACK: &str = "PACK rc 1
PROP Store.ran: number
PROP Store.run: object
VERB Store.run(sql: text)
Store.run_rc on-setter count:
  WHEN this.run_rc == 0:
    this.ran = this.ran + 1
Store.run_result on-setter again:
  WHEN this.run_result['id'] == 'a':
    this.run = {'id': 'b', 'sql': 'delete from c_vectors where k = 2'}
";

fn open(path: Option<String>, effects: bool) -> Host {
    let mut o = Options::new(path);
    o.effects = effects;
    let h = Host::open(o).unwrap();
    h.load_pack("rc", PACK).unwrap();
    h.rebuild();
    h
}

fn pump_until(h: &Host, what: &str, mut done: impl FnMut(&Host) -> bool) {
    let t = std::time::Instant::now();
    while t.elapsed() < std::time::Duration::from_secs(20) {
        h.pump();
        if done(h) { return; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}: {:?}", h.snapshot());
}

/// a live seat: two statements run (the second asked by a setter on the first one's receipt), then a write the signature refuses
fn live(path: &str) -> Host {
    let h = open(Some(path.to_string()), true);
    h.born("Store:s", "Store", props(json!({"ran": 0})), "person");
    h.write("Store:s", "run", json!({"id": "a", "sql": "delete from c_vectors where k = 1"}), "person");
    pump_until(&h, "both receipts", |h| h.get("Store:s", "run_result")["id"] == json!("b"));
    h.write("Store:s", "run", json!({"id": "bad", "sql": 7}), "person");   // `sql: text`: refused with a receipt
    pump_until(&h, "the refusal", |h| h.get("Store:s", "run_result")["id"] == json!("bad"));
    h
}

fn receipts(j: &[Line]) -> Vec<&Line> { j.iter().filter(|l| matches!(l, Line::Write { prop, .. } if prop.ends_with("_result") || prop.ends_with("_rc"))).collect() }

/// the engine's entities and the stored rows (values and writers), receipts INCLUDED (the `finished` of a receipt is the system's clock: only a journalled receipt gives it back);
/// the rows' `changed` clocks are the store's own bookkeeping, read from the host's clock, not the line's
fn state(h: &Host) -> (BTreeMap<String, J>, BTreeMap<String, J>) {
    let keep = |k: &String| k != "recall:dials";
    let bare = |mut v: J| { v.as_object_mut().map(|m| m.remove("changed")); v };
    (h.snapshot().into_iter().filter(|(k, _)| keep(k)).collect(), h.rows().into_iter().filter(|(k, _)| keep(k)).map(|(k, v)| (k, bare(v))).collect())
}

#[test]
fn a_driver_receipt_is_in_the_journal_with_its_time_and_the_drivers_writer() {
    let path = store();
    let h = live(&path);
    let j = h.journal();
    assert!(j.iter().all(|l| is_outside(l.writer())), "{j:?}");
    let r = receipts(&j);
    // a: result + rc; b (the setter's): its result (the rc is the same 0: no change, no write); the refusal of `bad` is derived again by a replay: no line
    assert_eq!(r.iter().filter(|l| l.writer() == "host:driver:run").count(), 3, "{r:?}");
    assert_eq!(r.len(), 3, "{r:?}");
    assert_eq!(h.rows()["Store:s"]["writers"]["run_result"], json!("trigger:field:driver:refused"), "the refusal is the last result and it is a derived write");
    let first = j.iter().position(|l| matches!(l, Line::Write { prop, new, .. } if prop == "run" && new["id"] == json!("a"))).expect("the write that asked");
    let rc = j.iter().position(|l| matches!(l, Line::Write { prop, .. } if prop == "run_rc")).unwrap();
    assert!(first < rc, "the receipt follows the request in the journal");
    let (Line::Write { ts: t0, .. }, Line::Write { ts: t1, .. }) = (&j[first], &j[rc]) else { panic!() };
    assert!(*t1 >= *t0 && *t1 > 0.0, "the receipt has its own time: {t0} {t1}");
    assert!(j.iter().any(|l| matches!(l, Line::Write { eid, prop, new, writer, .. } if eid == "Store:s" && prop == "run_rc" && new == &json!(0) && writer == "host:driver:run")));
    assert_eq!(h.journal_stored().unwrap(), j, "and the stored journal (what a later process replays) has them");
    // the row's writer is the same stamp: the time index shows who made it
    assert_eq!(h.rows()["Store:s"]["writers"]["run_rc"], json!("host:driver:run"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_replay_restores_the_receipts_and_ends_in_the_live_state_receipts_included() {
    let path = store();
    let h = live(&path);
    let j = h.journal();
    let r = open(None, false);
    r.replay(&j);
    assert_eq!(r.get("Store:s", "run_rc"), json!(0), "the receipt of the last statement that ran");
    assert_eq!(r.get("Store:s", "run_result")["id"], json!("bad"), "the refusal is derived again");
    let (live_e, live_r) = state(&h);
    let (rep_e, rep_r) = state(&r);
    assert_eq!(rep_e, live_e, "the engine's entities, receipts included");
    assert_eq!(rep_r, live_r, "the stored rows (values and writers), receipts included");
    assert_eq!(r.journal(), j, "the replay's own journal is the same");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_setter_that_reacts_to_a_receipt_runs_once_in_the_live_run_and_once_in_the_replay() {
    let path = store();
    let h = live(&path);
    let ran = h.get("Store:s", "ran");
    assert!(ran.as_i64().unwrap() >= 1, "the counting setter reacted: {ran}");
    let j = h.journal();
    let asked = |j: &[Line]| j.iter().filter(|l| matches!(l, Line::Write { prop, new, .. } if prop == "run" && new["id"] == json!("b"))).count();
    assert_eq!(asked(&j), 0, "the second statement was asked by a setter: a derived write, never journalled");
    let r = open(None, false);
    r.replay(&j);
    assert_eq!(r.get("Store:s", "ran"), ran, "the replay ran the counting setter as often as the live run did");
    assert_eq!(asked(&r.journal()), 0, "and the setter's effect was not journalled again");
    assert_eq!(receipts(&r.journal()).len(), receipts(&j).len(), "no receipt was added or doubled");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_journal_without_receipts_replays_as_before() {
    let path = store();
    let h = live(&path);
    let old: Vec<Line> = h.journal().into_iter().filter(|l| !matches!(l, Line::Write { writer, .. } if writer.starts_with("host:driver:"))).collect();
    assert!(old.len() < h.journal().len() && receipts(&old).is_empty());
    let r = open(None, false);
    r.replay(&old);
    assert_eq!(r.get("Store:s", "run_rc"), J::Null, "no effect ran and the journal has no receipt: none arrives");
    assert_eq!(r.get("Store:s", "ran"), json!(0), "nothing reacted to a receipt");
    assert_eq!(r.get("Store:s", "run_result")["id"], json!("bad"), "only the refusal, which the engine derives again");
    assert_eq!(r.journal(), old);
    let _ = std::fs::remove_file(&path);
}
