//! The stdlib drivers (#1044): fs reads as asynchronous getter built-ins; File and Command effects run by the engine
//! off its lock, their receipts landing as `<verb>_result`; entity scripts never trigger one.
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
File.text getter: read(this.path) if this.path else None
File.info getter: stat(this.path) if this.path else None
Dir.names getter: [e['name'] for e in (listdir(this.path) or [])] if this.path else []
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

