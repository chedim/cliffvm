//! A refusal of a write from outside the engine (a peer's) is a change like any other: what reads `refused` is computed again.
use cliffvm::fields::Fields;
use cliffvm::store::Store;
use cliffvm::vm::{Core, Host, Write};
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

fn dir() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("drivers-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PACK: &str = "PACK std 1
Box.said getter: str(this.refused) if this.refused != None else None
";

fn world(d: &std::path::Path) -> (Core, Fields) {
    let mut f = Fields::goalgraph();
    f.set_pack("std", PACK).unwrap();
    let mut c = Core::new();
    c.store = Some(Store::io_only(d.to_str().unwrap()));
    (c, f)
}
fn put(c: &mut Core, f: &mut Fields, eid: &str, p: &str, v: J, writer: &str) {
    let w = Write { eid: eid.into(), prop: p.into(), new: v, old: J::Null, writer: writer.into(), chain: json!({}), seq: 9 };
    c.hear(w.clone(), None, 2.0);
    let mut seq = 10;
    f.react(c, &H, w, 2.0, &mut seq);
}
fn land(c: &mut Core, f: &mut Fields) {
    let w = c.store.as_ref().unwrap().waiter();
    let t = std::time::Instant::now();
    while w.pending() > 0 && t.elapsed().as_secs() < 10 { w.wait(Some(std::time::Duration::from_millis(100))); let mut s = 30; f.settle(c, &H, 3.0, &mut s); }
    let mut s = 40; f.settle(c, &H, 3.0, &mut s);
}

#[test]
fn a_getter_that_reads_refused_sees_a_refusal_from_outside() {
    let d = dir();
    let (mut c, mut f) = world(&d);
    c.load("Box:a".into(), "Box".into(), json!({"n": 1}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    f.refuse_outside(&mut c, "Box:a", "no".to_string(), 2.0, &mut s);
    f.settle(&mut c, &H, 3.0, &mut s);
    assert_eq!(c.docs.get("Box:a").and_then(|e| e.props.get("said").cloned()), Some(json!("no")));
}
