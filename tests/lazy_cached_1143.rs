//! CACHED LAZY GETTERS (#1143, operator 2026-11-30): `X.f lazy cached getter: <expr>` is computed where it is READ (never in a round), and its value is KEPT with the cells it read. A change of any of them drops the value (it is not
//! recomputed: the next read computes it again), so a reader that reads it twice, in two evaluations, pays once while nothing it depends on changes. A lazy getter without `cached` is never kept.
use cliffvm::fields::Fields;
use cliffvm::vm::{Core, Host};
use serde_json::{json, Value as J};

struct H;
impl Host for H {
    fn resolve(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn resolve_exact(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}
const PACK: &str = "PACK lc 1\nBox.plain lazy getter: this.n * 10\nBox.kept lazy cached getter: this.n * 10\nBox.chain lazy cached getter: this.kept + this.m\nBox.count lazy cached getter: len(instances('Box'))\nBox.shown getter: this.kept + 1\nBox.solo lazy cached getter: this.n * 7\n";

fn world() -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("lc", PACK).unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:a".into(), "Box".into(), json!({"n": 3, "m": 1}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}
fn read(c: &mut Core, src: &str) -> J { c.eval_traced(src, &[], &[], None, "test").0.unwrap_or_else(|e| json!({"error": e})) }
fn write(c: &mut Core, f: &mut Fields, seq: &mut i64, eid: &str, prop: &str, new: J, old: J) {
    let w = cliffvm::vm::Write { eid: eid.into(), prop: prop.into(), new, old, writer: "person".into(), chain: json!({}), seq: { *seq += 1; *seq } };
    c.hear(w.clone(), None, 2.0);
    f.react(c, &H, w, 2.0, seq);
    f.settle(c, &H, 2.0, seq);
}

#[test]
fn a_cached_lazy_getter_is_computed_once_for_two_reads_in_two_evaluations_and_a_plain_one_each_time() {
    let (mut c, _f, _) = world();
    let before = c.lazy_evals();
    assert_eq!(read(&mut c, "${'Box:a'}['solo']"), json!(21));
    assert_eq!(read(&mut c, "${'Box:a'}['solo']"), json!(21));
    assert_eq!(c.lazy_evals() - before, 1, "the second read is the kept value");
    let before = c.lazy_evals();
    read(&mut c, "${'Box:a'}['plain']"); read(&mut c, "${'Box:a'}['plain']");
    assert_eq!(c.lazy_evals() - before, 2, "a lazy getter without `cached` is computed at every read");
}

#[test]
fn a_change_of_what_it_read_drops_the_value_and_the_next_read_computes_it_again() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(read(&mut c, "${'Box:a'}['solo']"), json!(21));
    write(&mut c, &mut f, &mut seq, "Box:a", "n", json!(5), json!(3));
    let before = c.lazy_evals();
    assert_eq!(read(&mut c, "${'Box:a'}['solo']"), json!(35), "not the old value");
    assert_eq!(c.lazy_evals() - before, 1, "computed again, once");
    assert_eq!(read(&mut c, "${'Box:a'}['solo']"), json!(35));
    assert_eq!(c.lazy_evals() - before, 1, "and kept again");
}

#[test]
fn a_cached_getter_that_reads_another_is_dropped_when_what_the_other_read_changes() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(read(&mut c, "${'Box:a'}['chain']"), json!(31));
    write(&mut c, &mut f, &mut seq, "Box:a", "n", json!(4), json!(3));
    assert_eq!(read(&mut c, "${'Box:a'}['chain']"), json!(41), "the chain follows n through `kept`");
    write(&mut c, &mut f, &mut seq, "Box:a", "m", json!(2), json!(1));
    assert_eq!(read(&mut c, "${'Box:a'}['chain']"), json!(42), "and m");
}

#[test]
fn a_getter_that_lists_a_class_is_dropped_when_the_class_gains_a_member() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(read(&mut c, "${'Box:a'}['count']"), json!(1));
    c.load("Box:b".into(), "Box".into(), json!({"n": 1}).as_object().unwrap().clone(), None, 2.0);
    f.born(&mut c, &H, "Box:b", 2.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    assert_eq!(read(&mut c, "${'Box:a'}['count']"), json!(2), "a birth reaches the class list it read");
}

#[test]
fn an_eager_reader_of_a_cached_lazy_getter_still_follows_it() {
    let (mut c, mut f, mut seq) = world();
    assert_eq!(c.docs["Box:a"].props.get("shown"), Some(&json!(31)));
    write(&mut c, &mut f, &mut seq, "Box:a", "n", json!(5), json!(3));
    assert_eq!(c.docs["Box:a"].props.get("shown"), Some(&json!(51)), "the reader recomputed and read the dropped getter afresh");
}

#[test]
fn a_cached_getter_is_not_in_the_entitys_properties_and_cached_needs_lazy() {
    let (c, _f, _) = world();
    assert!(c.docs["Box:a"].props.get("kept").is_none(), "kept in the cache, never stored in the entity");
    let mut f = Fields::goalgraph();
    let e = f.set_pack("bad", "PACK bad 1\nBox.x cached getter: 1\n").unwrap_err();
    assert!(e.contains("lazy"), "{e}");
}

#[test]
fn a_change_of_a_cell_that_thousands_of_kept_values_read_drops_them_all_in_linear_time() {
    // Memo's seat sat at 99% CPU (2026-12-17): every peer write to a hot cell dropped its readers one by one, and each drop scanned the whole list of the readers of every cell it had read, so N readers cost N squared
    const N: usize = 30_000;
    let mut f = Fields::goalgraph();
    f.set_pack("sc", "PACK sc 1\nBox.sees lazy cached getter: ${'Box:hot'}['n'] + this.n\n").unwrap();
    let mut c = Core::new();
    c.set_lazy(f.lazy_handle());
    c.load("Box:hot".into(), "Box".into(), json!({"n": 1}).as_object().unwrap().clone(), None, 0.0);
    for i in 0..N { c.load(format!("Box:r{i}"), "Box".into(), json!({"n": i}).as_object().unwrap().clone(), None, 0.0); }
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    for i in 0..N { assert_eq!(read(&mut c, &format!("${{'Box:r{i}'}}['sees']")), json!(1 + i as i64)); }
    let kept = c.lazy_evals();
    let t = std::time::Instant::now();
    write(&mut c, &mut f, &mut seq, "Box:hot", "n", json!(2), json!(1));
    let took = t.elapsed();
    assert!(took < std::time::Duration::from_secs(2), "dropping {N} kept values took {took:?} (the bound is mine, tried, not decided)");
    assert_eq!(read(&mut c, "${'Box:r7'}['sees']"), json!(9), "a dropped value is computed again, from the new cell");
    assert_eq!(c.lazy_evals() - kept, 1, "and only that one");
}
