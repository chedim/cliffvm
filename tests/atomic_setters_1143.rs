//! A SETTER IS ATOMIC (docs/waves.md, section 5f; operator 2026-12-18): a setter run commits together or not at all. An error in it (here: the step budget, the case that left Memo's half-written tool rows on
//! 2026-11-29) undoes every value it stored, removes the entities it made, and starts none of the effects it asked for; the `refused` receipt is still written, after the undo. A setter that finishes is
//! unchanged, and replaying the journal gives the live state.
mod common;

use cliffvm::expr;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn store() -> String {
    let n = common::unique();
    std::env::temp_dir().join(format!("atomic-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()
}
fn open(path: &str, effects: bool) -> Host {
    let mut o = Options::new(Some(path.to_string()));
    o.effects = effects;
    let h = Host::open(o).unwrap();
    h.load_pack("at", PACK).unwrap();
    h.rebuild();
    h
}
/// `boom` writes a value, an entity of another class, an entity it makes and a program run, then spends more steps than the budget allows; `fine` does the same and finishes.
const PACK: &str = "PACK at 1
PROP Box.big: list of number
PROP Box.small: list of number
PROP Box.c: number
PROP Other.seen: number
PROP Made.x: number
PROP Box.dir: text
PROP Store.run: object
PROP Box.a: number
PROP Box.b: number
PROP Box.d: number
Made.shown getter: this.eid
Box.boom on-setter boom:
  WHEN this.boom == True:
    this.a = 1
    ('Other:o').seen = 2
    Made:m = Made(x: 3)
    ('Store:f').run = {'id': 'w', 'sql': 'delete from c_vectors where k = 1'}
    this.b = len([x + 1 for x in this.big])
Box.fine on-setter fine:
  WHEN this.fine == True:
    this.c = 1
    ('Other:o').seen = 2
    Made:k = Made(x: 3)
    ('Store:g').run = {'id': 'w', 'sql': 'delete from c_vectors where k = 2'}
    this.d = len([x + 1 for x in this.small])
";
const BUDGET: u64 = 60;
struct Budget;
impl Budget { fn on() -> Budget { expr::set_eval_budget(Some(BUDGET)); Budget } }
impl Drop for Budget { fn drop(&mut self) { expr::set_eval_budget(None); } }

fn world(path: &str, effects: bool, dir: &str) -> Host {
    let h = open(path, effects);
    h.born("Other:o", "Other", props(json!({})), "person");
    h.born("Store:f", "Store", props(json!({})), "person");
    h.born("Store:g", "Store", props(json!({})), "person");
    h.born("Box:b", "Box", props(json!({"dir": dir, "big": (0..500).collect::<Vec<i32>>(), "small": [1, 2, 3]})), "person");
    h.pump();
    h
}

#[test]
fn a_setter_that_errors_leaves_the_state_as_it_was_and_the_receipt() {
    let dir = std::env::temp_dir().join(format!("atomic-d-{}", common::unique())); std::fs::create_dir_all(&dir).unwrap();
    let h = world(&store(), false, dir.to_str().unwrap());
    let _b = Budget::on();
    h.write("Box:b", "boom", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Box:b", "a"), J::Null, "its first write was undone");
    assert_eq!(h.get("Other:o", "seen"), J::Null, "its write on another entity was undone");
    assert!(h.get("Box:b", "refused").to_string().contains("budget"), "the error is still told: {}", h.get("Box:b", "refused"));
}

#[test]
fn an_entity_the_failed_setter_made_is_gone() {
    let dir = std::env::temp_dir().join(format!("atomic-d-{}", common::unique())); std::fs::create_dir_all(&dir).unwrap();
    let h = world(&store(), false, dir.to_str().unwrap());
    let _b = Budget::on();
    h.write("Box:b", "boom", json!(true), "person");
    h.pump();
    assert!(!h.exists("Made:m"), "the birth was undone");
}

#[test]
fn an_effect_the_failed_setter_asked_for_never_reaches_the_driver() {
    let dir = std::env::temp_dir().join(format!("atomic-d-{}", common::unique())); std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    let h = world(&store(), true, d);
    h.write("Box:b", "fine", json!(true), "person");   // the control: a setter that finishes runs its program
    for _ in 0..50 { h.pump(); if h.get("Store:g", "run_rc") == json!(0) { break; } std::thread::sleep(std::time::Duration::from_millis(20)); }
    assert_eq!(h.get("Store:g", "run_rc"), json!(0), "the control: a finished setter's effect ran: {}", h.get("Store:g", "run_result"));
    let _b = Budget::on();
    h.write("Box:b", "boom", json!(true), "person");
    for _ in 0..25 { h.pump(); std::thread::sleep(std::time::Duration::from_millis(20)); }
    assert_eq!(h.get("Store:f", "run_result"), J::Null, "the failed setter's program never started");
}

#[test]
fn a_setter_that_finishes_keeps_everything_it_wrote() {
    let dir = std::env::temp_dir().join(format!("atomic-d-{}", common::unique())); std::fs::create_dir_all(&dir).unwrap();
    let h = world(&store(), false, dir.to_str().unwrap());
    let _b = Budget::on();
    h.write("Box:b", "fine", json!(true), "person");
    h.pump();
    assert_eq!((h.get("Box:b", "c"), h.get("Other:o", "seen"), h.get("Box:b", "d")), (json!(1), json!(2), json!(3)), "{}", h.get("Box:b", "refused"));
    assert!(h.exists("Made:k"), "the entity it made stays");
    assert_eq!(h.get("Box:b", "refused"), J::Null, "no receipt of an error");
}

#[test]
fn replaying_the_journal_of_a_run_with_a_failed_setter_gives_the_live_state() {
    let dir = std::env::temp_dir().join(format!("atomic-d-{}", common::unique())); std::fs::create_dir_all(&dir).unwrap();
    let path = store();
    let _b = Budget::on();
    let seen = |h: &Host| (h.get("Box:b", "a"), h.get("Other:o", "seen"), h.exists("Made:m"));
    let live = {
        let h = world(&path, false, dir.to_str().unwrap());
        h.write("Box:b", "boom", json!(true), "person");
        h.pump();
        seen(&h)
    };
    let again = open(&path, false);
    again.pump();
    assert_eq!(live, seen(&again), "the replay is the live run");
    assert_eq!(live.0, J::Null, "and in the live run the setter's writes are not there");
}
