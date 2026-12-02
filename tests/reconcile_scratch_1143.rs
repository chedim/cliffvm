//! A pack's install or removal costs what the pack changes, not the size of the store (#1143, Memo 2026-11-27: every `run_cliff` block loads and retires scratch packs,
//! and each one looked up the `failed` keys of EVERY entity that has some, against every getter, so a call cost more the longer a turn ran).
//! `Fields::reconcile_checks` counts those lookups: removing a pack drops the `failed` keys of ITS getters' properties and looks at no other entity.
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

const BASE: &str = "PACK base 1\nThing.size getter: this.n + 1\n";
const SCRATCH: &str = "PACK scratch 1\nScratch.val getter: 1 + 1\n";

fn world(failed_entities: usize) -> (Core, Fields, i64) {
    let mut f = Fields::goalgraph();
    f.set_pack("base", BASE).unwrap();
    f.set_pack("scratch", SCRATCH).unwrap();
    let mut c = Core::new();
    for i in 0..failed_entities {
        // an entity whose getter `size` failed: its `failed` names a property the BASE pack still has a getter for
        c.load(format!("Thing:{i}"), "Thing".into(), json!({"n": "x", "failed": {"size": "n is not a number"}}).as_object().unwrap().clone(), None, 0.0);
    }
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f, seq)
}

#[test]
fn removing_a_scratch_pack_looks_at_no_entity_of_the_store() {
    let (mut c, mut f, mut seq) = world(300);
    let before = f.reconcile_checks;
    f.remove_pack_clean(&mut c, &H, "scratch", 2.0, &mut seq);
    assert_eq!(f.reconcile_checks - before, 0, "the scratch pack's properties are in no entity's `failed`: nothing to look up");
}

#[test]
fn installing_a_scratch_pack_looks_at_no_entity_of_the_store() {
    let (mut c, mut f, mut seq) = world(300);
    f.remove_pack_clean(&mut c, &H, "scratch", 2.0, &mut seq);
    let before = f.reconcile_checks;
    f.set_pack_clean(&mut c, &H, "scratch", SCRATCH, 3.0, &mut seq).unwrap();
    assert_eq!(f.reconcile_checks - before, 0, "a new pack with a getter on a class no entity has: no `failed` key names its properties");
}

#[test]
fn a_failure_of_a_getter_the_pack_took_with_it_still_leaves() {
    let mut f = Fields::goalgraph();
    f.set_pack("scratch", "PACK scratch 1\nBox.val getter: this.n + 1\n").unwrap();
    let mut c = Core::new();
    c.load("Box:a".into(), "Box".into(), json!({"n": "x"}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert!(c.docs.get("Box:a").and_then(|e| e.props.get("failed")).map_or(false, |x| x.get("val").is_some()), "the getter failed on a text n, so `failed` names val");
    f.remove_pack_clean(&mut c, &H, "scratch", 2.0, &mut seq);
    assert!(c.docs.get("Box:a").and_then(|e| e.props.get("failed")).map_or(true, |x| x.get("val").is_none()), "the pack is gone: its failure left with it");
}

#[test]
fn a_failure_whose_getter_another_pack_still_has_stays() {
    let (mut c, mut f, mut seq) = world(3);
    f.remove_pack_clean(&mut c, &H, "scratch", 2.0, &mut seq);
    let fl = c.docs.get("Thing:0").and_then(|e| e.props.get("failed")).cloned();
    assert!(fl.map_or(false, |x| x.get("size").is_some()), "base still has `size`: its failure stays");
}
