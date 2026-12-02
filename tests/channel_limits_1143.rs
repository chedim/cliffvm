//! The limits of channels (#1143): how many may be open at once, and how much unread output one keeps (each its own process: the limits are the process's).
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
fn world(names: &[&str]) -> (Core, Fields) {
    let d = std::env::temp_dir().join(format!("chanlim-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let mut f = Fields::goalgraph();
    f.set_pack("chn", "PACK chn 1\nChannel.kind getter: 'channel'\n").unwrap();
    let mut c = Core::new();
    c.store = Some(Store::io_only(d.to_str().unwrap()));
    for n in names { c.load(format!("Channel:{n}"), "Channel".into(), json!({"cmd": "sh"}).as_object().unwrap().clone(), None, 0.0); }
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    (c, f)
}
fn call(c: &mut Core, f: &mut Fields, eid: &str, verb: &str, v: J) -> J {
    let w = Write { eid: eid.into(), prop: verb.into(), new: v, old: J::Null, writer: "person".into(), chain: json!({}), seq: 9 };
    c.hear(w.clone(), None, 2.0);
    let mut seq = 10;
    f.react(c, &H, w, 2.0, &mut seq);
    let wt = c.store.as_ref().unwrap().waiter();
    let t = std::time::Instant::now();
    while wt.pending() > 0 && t.elapsed().as_secs() < 20 { wt.wait(Some(std::time::Duration::from_millis(100))); let mut s = 30; f.settle(c, &H, 3.0, &mut s); }
    let mut s = 40; f.settle(c, &H, 3.0, &mut s);
    c.docs[eid].props.get(&format!("{verb}_result")).cloned().unwrap_or(J::Null)
}

#[test]
fn a_channel_past_the_cap_is_refused_until_one_is_closed_and_unread_output_is_capped() {
    cliffvm::channel::set_limits(2, 1);   // two open at once, 1 KB of unread output
    let (mut c, mut f) = world(&["a", "b", "c"]);
    assert_eq!(call(&mut c, &mut f, "Channel:a", "open", json!({"id": "1"}))["status"], "ok");
    assert_eq!(call(&mut c, &mut f, "Channel:b", "open", json!({"id": "2"}))["status"], "ok");
    let r = call(&mut c, &mut f, "Channel:c", "open", json!({"id": "3"}));
    assert!(r["status"] == "error" && r["head"].as_str().unwrap().contains("too many"), "{r}");
    // 100 KB of output into a 1 KB buffer: what is read is at most the cap, and the receipt says what was dropped
    let r = call(&mut c, &mut f, "Channel:a", "send", json!({"id": "s", "text": "head -c 100000 /dev/zero | tr '\\0' x; echo; echo done", "until": "done", "timeout_s": 10}));
    assert!(r["stdout_bytes"].as_u64().unwrap() <= 1024 + 16, "the unread output is capped: {} bytes", r["stdout_bytes"]);
    assert!(r["dropped_bytes"].as_u64().unwrap() > 90_000, "and the receipt says what went: {r}");
    call(&mut c, &mut f, "Channel:a", "close", json!({"id": "4"}));
    assert_eq!(call(&mut c, &mut f, "Channel:c", "open", json!({"id": "5"}))["status"], "ok", "a slot is free again");
    call(&mut c, &mut f, "Channel:b", "close", json!({"id": "6"}));
    call(&mut c, &mut f, "Channel:c", "close", json!({"id": "7"}));
}
