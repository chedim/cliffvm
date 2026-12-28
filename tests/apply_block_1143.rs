//! `APPLY <expr>` (#1143, operator 2026-11-27: the model's cliff must be FULL syntax, run without loading a pack): in a setter body, the text the expression gives is read as a setter's statements
//! (writes, locals, FOR, constructors, effects) and run right there, with the setter's own `this`. Nothing is installed. A block that does not parse, or fails, stops the setter with a receipt on the entity.
use cliffvm::fields::Fields;
use cliffvm::vm::{Core, Host, Write};
use serde_json::json;

struct H;
impl Host for H {
    fn resolve(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn resolve_exact(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}

const PACK: &str = "PACK ap 1\nPROP Box.m: number\nPROP Box.out: number\nBox.go on-setter run:\n  APPLY this.src\n";

fn world(src: &str) -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("ap", PACK).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3, "src": src}).as_object().unwrap().clone(), None, 0.0);
    c.load("Box:b".into(), "Box".into(), json!({"m": 10}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}
fn put(c: &mut Core, f: &mut Fields, seq: &mut i64, eid: &str, prop: &str, v: serde_json::Value) {
    *seq += 1;
    let w = Write { eid: eid.into(), prop: prop.into(), new: v, old: json!(null), writer: "person".into(), chain: json!({}), seq: *seq };
    c.hear(w.clone(), None, 2.0);
    f.react(c, &H, w, 2.0, seq);
    f.settle(c, &H, 2.0, seq);
}

#[test]
fn the_text_is_run_as_the_setters_own_statements_with_this_the_setters_entity() {
    let (mut c, mut f, mut seq) = world("this.out = this.n * 2");
    put(&mut c, &mut f, &mut seq, "Box:a", "go", json!(1));
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(6)), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn locals_for_and_writes_to_other_entities_all_work() {
    let (mut c, mut f, mut seq) = world("k = this.n + 1\nFOR i IN [1, 2, 3]:\n  ('Box:b').m = k * 100\nthis.out = k");
    put(&mut c, &mut f, &mut seq, "Box:a", "go", json!(1));
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(4)), "{:?}", c.docs["Box:a"].props);
    assert_eq!(c.docs["Box:b"].props.get("m"), Some(&json!(400)), "{:?}", c.docs["Box:b"].props);
}

#[test]
fn a_block_that_does_not_parse_writes_nothing_and_says_why_on_the_entity() {
    let (mut c, mut f, mut seq) = world("this.out = 1\nthis.oops =");
    put(&mut c, &mut f, &mut seq, "Box:a", "go", json!(1));
    assert_eq!(c.docs["Box:a"].props.get("out"), None, "nothing of a block that does not parse runs: {:?}", c.docs["Box:a"].props);
    let r = c.docs["Box:a"].props.get("refused").map(|v| v.to_string()).unwrap_or_default();
    assert!(r.contains("APPLY"), "the entity says why: {r}");
}

#[test]
fn a_block_that_applies_itself_is_stopped_by_a_depth_guard() {
    let (mut c, mut f, mut seq) = world("this.out = 1\nAPPLY this.src");
    put(&mut c, &mut f, &mut seq, "Box:a", "go", json!(1));
    let r = c.docs["Box:a"].props.get("refused").map(|v| v.to_string()).unwrap_or_default();
    assert!(r.contains("deeper than"), "the guard says so: {r}");
}
