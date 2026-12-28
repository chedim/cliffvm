//! A destroyed entity leaves nothing behind in the core (#1143, the memory that grew on Memo, 2026-12-28: every web request is an entity that is retired once it is answered,
//! and each one left its getters' read lists, null marks, reasons and locals in the core's tables for ever: ~500 rows and ~200 KB a request, with the entity count flat).
//! `unload` already forgot them; the destroy (`hear` of a null write on the entity) forgot only `seen` and `state`.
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

const PACK: &str = "PACK leak 1\nRESIDENT Thing\nPROP Thing.w: number\nThing.a getter: this.w + 1\nThing.b getter: ${'Other:1'}['w'] + this.a\nThing.n getter: this.missing\nThing.e getter: Error('no reply yet')\nThing.l getter:\n  q9 = this.w + 2\n  q9 * 2\n";

fn left(c: &Core, eid: &str) -> usize {
    c.getter_reads.keys().filter(|k| k.0 == eid).count() + c.nulled.iter().filter(|k| k.0 == eid).count() + c.why.keys().filter(|k| k.0 == eid).count() + c.locals.keys().filter(|k| k.0 == eid).count()
}

#[test]
fn a_destroyed_entity_leaves_no_read_list_null_mark_reason_or_local_in_the_core() {
    let mut f = Fields::goalgraph();
    f.set_pack("leak", PACK).unwrap();
    let mut c = Core::new();
    c.load("Other:1".into(), "Other".into(), json!({"w": 1}).as_object().unwrap().clone(), None, 0.0);
    c.load("Thing:1".into(), "Thing".into(), json!({"w": 1}).as_object().unwrap().clone(), None, 0.0);
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    assert!(left(&c, "Thing:1") > 0, "the getters left their marks (the test is not vacuous): reads {} nulled {} why {} locals {}", c.getter_reads.len(), c.nulled.len(), c.why.len(), c.locals.len());
    f.remove_many(&mut c, &H, &["Thing:1".to_string()], 3.0, &mut seq);
    assert_eq!(left(&c, "Thing:1"), 0, "nothing of the destroyed entity is left: reads {:?} nulled {:?} why {:?} locals {:?}",
        c.getter_reads.keys().filter(|k| k.0 == "Thing:1").collect::<Vec<_>>(), c.nulled.iter().filter(|k| k.0 == "Thing:1").collect::<Vec<_>>(),
        c.why.keys().filter(|k| k.0 == "Thing:1").collect::<Vec<_>>(), c.locals.keys().filter(|k| k.0 == "Thing:1").collect::<Vec<_>>());
}
