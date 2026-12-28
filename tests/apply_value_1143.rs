//! `<target> = eval(<text>)` (#1143, operator 2026-11-29: "no result = null", ONE operation for a read and a write, no temporary packs): the text is run as a setter's statements (as `APPLY <expr>` does), and the target is
//! written with the value of the text's LAST line when that line is a bare expression, with null when the text ends in a statement (a write, a local, a loop) or is empty. 
//! `eval(entity, text)` stays the pure getter-side form of the same thing: a block of locals and a value, no writes.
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

/// `out` holds what the text gave: its declared type is the test's (`{ty}`)
fn pack(ty: &str) -> String { format!("PACK av 1\nPROP Box.out: {ty}\nPROP Box.m: number\nBox.go on-setter run:\n  this.out = eval(this.src)\nBox.w getter: str(why(this.out))\n") }

fn world(src: &str, ty: &str) -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("av", &pack(ty)).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3, "src": src}).as_object().unwrap().clone(), None, 0.0);
    c.load("Box:b".into(), "Box".into(), json!({"m": 10}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}
fn go(src: &str) -> (Core, Fields, i64) { go_as(src, "number") }
fn go_as(src: &str, ty: &str) -> (Core, Fields, i64) {
    let (mut c, mut f, mut seq) = world(src, ty);
    seq += 1;
    let w = Write { eid: "Box:a".into(), prop: "go".into(), new: json!(1), old: json!(null), writer: "person".into(), chain: json!({}), seq };
    c.hear(w.clone(), None, 2.0);
    f.react(&mut c, &H, w, 2.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    (c, f, seq)
}
fn prop(c: &Core, eid: &str, p: &str) -> Option<serde_json::Value> { c.docs[eid].props.get(p).cloned() }

#[test]
fn a_text_that_ends_in_a_value_gives_that_value_locals_included() {
    let (c, _f, _s) = go("k = this.n + 1\nk * 10");
    assert_eq!(prop(&c, "Box:a", "out"), Some(json!(40)), "{:?}", c.docs["Box:a"].props);
    assert_eq!(prop(&c, "Box:a", "refused"), None, "a read is not refused for writing nothing");
}

#[test]
fn a_text_that_ends_in_a_write_gives_the_value_the_property_holds_after_it() {
    let (c, _f, _s) = go("('Box:b').m = 7");
    assert_eq!(prop(&c, "Box:b", "m"), Some(json!(7)), "{:?}", c.docs["Box:b"].props);
    assert_eq!(prop(&c, "Box:a", "out"), Some(json!(7)), "the result of a write is what was set: {:?}", c.docs["Box:a"].props);
    assert_eq!(prop(&c, "Box:a", "refused"), None);
}

#[test]
fn a_refused_write_gives_null_and_the_reason_is_the_receipt_on_the_entity() {
    let (c, _f, _s) = go("('Box:b').cls = 'X'");
    assert_eq!(prop(&c, "Box:a", "out"), None, "nothing was set: {:?}", c.docs["Box:a"].props);
    let r = prop(&c, "Box:a", "refused").map(|v| v.to_string()).unwrap_or_default();
    assert!(r.contains("read-only"), "the entity says why: {r}");
}

#[test]
fn a_text_with_writes_and_a_last_value_does_both() {
    let (c, _f, _s) = go("('Box:b').m = this.n\nthis.n + 1");
    assert_eq!(prop(&c, "Box:b", "m"), Some(json!(3)), "{:?}", c.docs["Box:b"].props);
    assert_eq!(prop(&c, "Box:a", "out"), Some(json!(4)), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn a_text_of_locals_only_or_an_empty_one_is_null_and_not_refused() {
    for src in ["k = 5", "", "FOR i IN [1, 2]:\n  j = i"] {
        let (c, _f, _s) = go(src);
        assert_eq!(prop(&c, "Box:a", "out"), None, "{src:?}: {:?}", c.docs["Box:a"].props);
        assert_eq!(prop(&c, "Box:a", "refused"), None, "{src:?}: nothing to write is not a refusal");
    }
}

#[test]
fn a_read_of_what_is_not_there_is_null_and_keeps_the_reason() {
    let (c, _f, _s) = go("${'Nope:x'}['q']");
    assert_eq!(prop(&c, "Box:a", "out"), None);
    assert_eq!(prop(&c, "Box:a", "refused"), None);
    assert!(prop(&c, "Box:a", "w").map(|v| v.to_string()).unwrap_or_default().contains("Nope:x"), "the null says why it is null (the reason of the read, not of the property): {:?}", c.docs["Box:a"].props);
}

#[test]
fn a_text_that_does_not_run_writes_nothing_and_says_why() {
    let (c, _f, _s) = go("('Box:b').m = 99\n1 +");
    assert_eq!(prop(&c, "Box:b", "m"), Some(json!(10)), "nothing of a block that does not run: {:?}", c.docs["Box:b"].props);
    assert!(prop(&c, "Box:a", "refused").map(|v| v.to_string()).unwrap_or_default().contains("eval"), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn a_last_value_may_span_lines() {
    let (c, _f, _s) = go_as("k = [1, 2, 3]\n[x * 2\n for x in k]", "list of number");
    assert_eq!(prop(&c, "Box:a", "out"), Some(json!([2, 4, 6])), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn a_block_may_break_a_list_a_dict_or_a_call_over_lines_anywhere() {
    // a newline between the elements of a list, the entries of a dict, the arguments of a call or the items of a tuple is a space; a parenthesised block still ends its lines at a newline
    for (src, ty) in [("k = [1, 2, 3]\nm = {'a': k[0],\n 'b': len(\n k)}\nm['b']", "number"), ("[1,\n 2,\n 3]", "list of number"), ("k = 5\n(k,\n k + 1)", "list of number")] {
        let (c, _f, _s) = go_as(src, ty);
        assert!(prop(&c, "Box:a", "out").is_some(), "{src:?}: {:?}", c.docs["Box:a"].props);
        assert_eq!(prop(&c, "Box:a", "refused"), None, "{src:?}");
    }
}

#[test]
fn a_text_with_an_escaped_quote_or_a_bracket_inside_it_does_not_continue_the_line() {
    let (c, _f, _s) = go_as("k = 'the seat\\'s (own'\n('Box:b').m = 5\nk", "text");
    assert_eq!(prop(&c, "Box:b", "m"), Some(json!(5)), "{:?}", c.docs["Box:b"].props);
    assert_eq!(prop(&c, "Box:a", "out"), Some(json!("the seat's (own")), "{:?}", c.docs["Box:a"].props);
}
