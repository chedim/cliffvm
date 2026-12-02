//! LAZY GETTERS (#1143, Memo 2026-11-27): `X.f lazy getter: <expr>` is computed when something READS it, in the reader's own evaluation (so the reader depends on what the expression read),
//! and is never stored, never cached and never computed in a round. For data that no longer changes (a finished chat message's views): an eager getter held a copy of every tool result
//! of every message in memory and loaded every tool entity when its message loaded.
use cliffvm::fields::Fields;
use cliffvm::vm::{Core, Host};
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

const PACK: &str = "PACK lz 1\nBox.double getter: this.n * 2\nBox.big lazy getter: this.n * 100\nBox.reads_big getter: this.big + 1\nBox.loop lazy getter: this.loop\n";

fn world() -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("lz", PACK).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}

fn read(c: &mut Core, src: &str) -> serde_json::Value { c.eval_traced(src, &[], &[], None, "test").0.unwrap_or_else(|e| json!({"error": e})) }

#[test]
fn a_lazy_getter_is_not_computed_in_a_round_and_is_not_stored() {
    let (c, _f, _) = world();
    let p = &c.docs["Box:a"].props;
    assert_eq!(p.get("double"), Some(&json!(6)), "the eager getter is there: {p:?}");
    assert!(p.get("big").is_none(), "the lazy getter is not in the entity's properties: {p:?}");
}

#[test]
fn reading_it_computes_it_from_the_entity_as_it_is_now() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(read(&mut c, "${'Box:a'}['big']"), json!(300));
    // the entity changes: the very next read sees it (nothing was cached)
    let w = cliffvm::vm::Write { eid: "Box:a".into(), prop: "n".into(), new: json!(5), old: json!(3), writer: "person".into(), chain: json!({}), seq: { seq += 1; seq } };
    c.hear(w.clone(), None, 2.0);
    f.react(&mut c, &H, w, 2.0, &mut seq);
    assert_eq!(read(&mut c, "${'Box:a'}['big']"), json!(500));
}

#[test]
fn an_eager_getter_that_reads_a_lazy_one_gets_its_value_and_follows_its_inputs() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(c.docs["Box:a"].props.get("reads_big"), Some(&json!(301)), "{:?}", c.docs["Box:a"].props);
    let w = cliffvm::vm::Write { eid: "Box:a".into(), prop: "n".into(), new: json!(5), old: json!(3), writer: "person".into(), chain: json!({}), seq: { seq += 1; seq } };
    c.hear(w.clone(), None, 2.0);
    f.react(&mut c, &H, w, 2.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    assert_eq!(c.docs["Box:a"].props.get("reads_big"), Some(&json!(501)), "the reader recomputed when the lazy getter's input changed: {:?}", c.docs["Box:a"].props);
}

#[test]
fn a_lazy_getter_that_reads_itself_is_an_error_not_a_crash() {
    let (mut c, _f, _) = world();
    assert_eq!(read(&mut c, "${'Box:a'}['loop'] is Error"), json!(true), "the recursion ends in an Error value");
    assert_eq!(read(&mut c, "${'Box:a'}['big']"), json!(300), "and the seat is as it was");
}

#[test]
fn an_eager_getter_declared_before_what_a_lazy_getter_reads_still_gets_the_settled_value() {
    // top reads mid (lazy), mid reads base (eager): top is declared FIRST, and must still end at (3+1)*2+1
    let pack = "PACK lv 1\nBox.top getter: this.mid + 1\nBox.mid lazy getter: this.base * 2\nBox.base getter: this.n + 1\n";
    let mut f = Fields::goalgraph();
    f.set_pack("lv", pack).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert_eq!(c.docs["Box:a"].props.get("top"), Some(&json!(9)), "{:?}", c.docs["Box:a"].props);
    // and a live change reaches it through the lazy getter
    let w = cliffvm::vm::Write { eid: "Box:a".into(), prop: "n".into(), new: json!(5), old: json!(3), writer: "person".into(), chain: json!({}), seq: { seq += 1; seq } };
    c.hear(w.clone(), None, 2.0);
    f.react(&mut c, &H, w, 2.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    assert_eq!(c.docs["Box:a"].props.get("top"), Some(&json!(13)), "{:?}", c.docs["Box:a"].props);
}

#[test]
fn an_eager_getter_sits_above_what_the_lazy_getters_it_reads_read() {
    // `top` reads `mid` (lazy), `mid` reads `base`: top must be computed after base (a SETTER on `top` fires once, on the first value it computes)
    let pack = "PACK lv2 1\nBox.top getter: this.mid + 1\nBox.mid lazy getter: this.base * 2\nBox.base getter: this.n + 1\n";
    let mut f = Fields::goalgraph();
    f.set_pack("lv2", pack).unwrap();
    let (top, base) = (f.level_of("Box", "top").unwrap(), f.level_of("Box", "base").unwrap());
    assert!(top > base, "top (level {top}) reads base (level {base}) through a lazy getter: it must sit above it");
}

#[test]
fn the_hosts_read_of_a_property_evaluates_a_lazy_getter_too() {
    let (mut c, _f, _) = world();
    assert_eq!(c.lazy_get("Box:a", "big"), Some(json!(300)), "a lazy getter answers a read of its property by the host's API");
    assert_eq!(c.lazy_get("Box:a", "n"), None, "a stored property is not a lazy getter's");
    assert_eq!(c.lazy_get("Box:zz", "big"), None, "an entity that is not there has none");
}

#[test]
fn a_lazy_getter_is_evaluated_once_per_evaluation_however_often_it_is_read() {
    // `rows` is read three times per element, for 50 elements: 150 reads in ONE evaluation, one computation of `rows`
    let pack = "PACK once 1\nBox.rows lazy getter: [this.n + i for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]]\nBox.cards lazy getter: [{'a': this.rows[i], 'b': this.rows[i] + 1, 'c': this.rows[i] + 2} for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]]\n";
    let mut f = Fields::goalgraph();
    f.set_pack("once", pack).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    let before = c.lazy_evals();
    assert_eq!(read(&mut c, "len(${'Box:a'}['cards'])"), json!(10));
    let used = c.lazy_evals() - before;
    assert!(used <= 2, "`cards` read once, `rows` thirty times inside it: {used} lazy evaluations (one each at most)");
    // a second top-level evaluation starts afresh (nothing is cached across evaluations: the world may have changed)
    let before = c.lazy_evals();
    assert_eq!(read(&mut c, "len(${'Box:a'}['cards'])"), json!(10));
    assert!(c.lazy_evals() - before >= 1, "the next evaluation computes again");
}

const ARMS: &str = "PACK lz2 1\nBox.pick lazy getter:\n  WHEN this.n == None: None\n  ELSE WHEN this.n > 100: 'big'\n  ELSE:\n    m = this.n + 1\n    [m, this.n]\nBox.shown getter: this.pick\n";

#[test]
fn a_lazy_getter_of_several_arms_answers_by_its_arm() {
    let mut f = Fields::goalgraph();
    f.set_pack("lz2", ARMS).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3}).as_object().unwrap().clone(), None, 0.0);
    c.load("Box:b".into(), "Box".into(), json!({"n": 500}).as_object().unwrap().clone(), None, 0.0);
    c.load("Box:c".into(), "Box".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert_eq!(read(&mut c, "${'Box:a'}['pick']"), json!([4, 3]), "the last arm");
    assert_eq!(read(&mut c, "${'Box:b'}['pick']"), json!("big"), "the middle arm");
    assert_eq!(read(&mut c, "${'Box:c'}['pick']"), json!(null), "the first arm");
}
