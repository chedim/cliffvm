//! An entity's arrival asks how near each CLASS of the getters is to it once, not once per getter (#1143, Memo 2026-11-27: a cold history load brought in about a thousand entities and each
//! arrival walked the ISA chain for every one of the field's hundreds of getters: about 12 ms an entity, the larger part of the load). `Fields::rank_checks` counts the asks.
use cliffvm::fields::Fields;
use cliffvm::vm::Core;
use serde_json::json;
use std::sync::atomic::Ordering;

#[test]
fn an_arrival_asks_once_per_getter_class_not_once_per_getter() {
    // 40 getters on 2 classes
    let mut src = String::from("PACK many 1\n");
    for i in 0..20 { src.push_str(&format!("Alpha.g{i} getter: this.n + {i}\nBeta.h{i} getter: this.n * {i}\n")); }
    let mut f = Fields::goalgraph();
    f.set_pack("many", &src).unwrap();
    let mut c = Core::new();
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    let before = f.rank_checks.load(Ordering::Relaxed);
    f.arrive(&mut c, "Alpha:1".into(), "Alpha".into(), json!({"n": 1}).as_object().unwrap().clone(), 2.0);
    let asked = f.rank_checks.load(Ordering::Relaxed) - before;
    let classes = f.classes().len();
    assert!(asked <= classes as u64, "one arrival asked {asked} times for {classes} classes (46 getters in all): once per class at most");
    assert!(asked < 10, "{asked} asks for one entity: the 40 getters of 2 classes did not each ask");
}

#[test]
fn what_an_arrival_computes_is_the_same_as_before() {
    let mut src = String::from("PACK many 1\n");
    for i in 0..5 { src.push_str(&format!("Alpha.g{i} getter: this.n + {i}\nBeta.h{i} getter: this.n * {i}\n")); }
    let mut f = Fields::goalgraph();
    f.set_pack("many", &src).unwrap();
    let mut c = Core::new();
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    f.arrive(&mut c, "Alpha:1".into(), "Alpha".into(), json!({"n": 10}).as_object().unwrap().clone(), 2.0);
    f.arrive(&mut c, "Beta:1".into(), "Beta".into(), json!({"n": 10}).as_object().unwrap().clone(), 2.0);
    let host = NoH;
    f.settle(&mut c, &host, 3.0, &mut seq);
    let alpha = &c.docs["Alpha:1"].props;
    let beta = &c.docs["Beta:1"].props;
    assert_eq!((alpha.get("g0"), alpha.get("g4"), alpha.get("h0")), (Some(&json!(10)), Some(&json!(14)), None), "{alpha:?}");
    assert_eq!((beta.get("h0"), beta.get("h4"), beta.get("g0")), (Some(&json!(0)), Some(&json!(40)), None), "{beta:?}");
}

struct NoH;
impl cliffvm::vm::Host for NoH {
    fn resolve(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn resolve_exact(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}
