//! `eval(entity, text)` (#1143, operator 2026-11-27: "why not just eval it?"): evaluate a BLOCK of text (locals, then the last line is the value, as a getter's body) with `this` = the entity,
//! in the reader's own evaluation: what the block reads is read by the reader (it is re-evaluated when that changes), nothing is installed. A parse error or a failure in the block is an Error value.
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

const PACK: &str = "PACK ev 1\nBox.out getter: eval(this, this.src)\nBox.loop getter: eval(this, 'eval(this, this.src2)')\n";

fn world(src: &str) -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("ev", PACK).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3, "src": src, "src2": "eval(this, this.src2)"}).as_object().unwrap().clone(), None, 0.0);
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
fn a_block_with_locals_is_evaluated_with_this_as_the_entity() {
    let (c, _f, _) = world("a = this.n * 2\na + 1");
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(7)), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn the_reader_follows_what_the_block_reads_and_the_text_itself() {
    let (mut c, mut f, mut seq) = world("this.n + ${'Box:b'}['m']");
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(13)));
    put(&mut c, &mut f, &mut seq, "Box:b", "m", json!(20));
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(23)), "another entity's property the block read moved: the reader recomputed");
    put(&mut c, &mut f, &mut seq, "Box:a", "src", json!("this.n * 100"));
    assert_eq!(c.docs["Box:a"].props.get("out"), Some(&json!(300)), "the text itself is an input");
}

#[test]
fn a_parse_error_or_a_failure_is_an_error_value_not_a_crash() {
    let (mut c, _f, _) = world("this.n +");
    let v = c.eval_traced("${'Box:a'}['out'] is Error", &[], &[], None, "t").0.unwrap();
    assert_eq!(v, json!(true), "an unfinished expression is an Error: {:?}", c.docs["Box:a"].props);
    let why = c.eval_traced("str(why(${'Box:a'}['out']))", &[], &[], None, "t").0.unwrap().to_string();
    assert!(why.len() > 5, "the reason is said: {why}");
}

#[test]
fn a_block_that_evaluates_itself_ends_in_an_error() {
    let (mut c, _f, _) = world("1");
    let v = c.eval_traced("${'Box:a'}['loop'] is Error", &[], &[], None, "t").0.unwrap();
    assert_eq!(v, json!(true));
}

#[test]
fn no_text_is_no_value() {
    let (mut c, _f, _) = world("1");
    let v = c.eval_traced("eval(this, None) == None", &[("this", "Box:a")], &[], None, "t").0.unwrap();
    assert_eq!(v, json!(true));
}
