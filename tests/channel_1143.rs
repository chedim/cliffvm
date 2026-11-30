//! CHANNELS (#1143, operator 2026-11-30): a `Channel` is a long-lived port to a program: `open` starts it once (a child that stays), `send` writes into its input and its receipt is what the program said since the
//! last receipt, `read` collects what arrived without writing, `close` ends it. State lives in the program (a shell keeps its directory and its variables between sends). Receipts land as `<verb>_result` on the same entity.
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
    let d = std::env::temp_dir().join(format!("chan-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    std::fs::create_dir_all(&d).unwrap();
    d
}
const PACK: &str = "PACK chn 1\nChannel.kind getter: 'channel'\n";
fn world(eid: &str, props: J) -> (Core, Fields) {
    cliffvm::channel::set_limits(64, 0);   // the tests share one process, and so one cap (the cap has its own test file)
    let mut f = Fields::goalgraph();
    f.set_pack("chn", PACK).unwrap();
    let mut c = Core::new();
    c.store = Some(Store::io_only(dir().to_str().unwrap()));
    c.load(eid.into(), "Channel".into(), props.as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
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
    while w.pending() > 0 && t.elapsed().as_secs() < 20 { w.wait(Some(std::time::Duration::from_millis(100))); let mut s = 30; f.settle(c, &H, 3.0, &mut s); }
    let mut s = 40; f.settle(c, &H, 3.0, &mut s);
}
/// write a verb and wait for its receipt
fn call(c: &mut Core, f: &mut Fields, eid: &str, verb: &str, v: J) -> J {
    put(c, f, eid, verb, v, "person");
    land(c, f);
    c.docs[eid].props.get(&format!("{verb}_result")).cloned().unwrap_or(J::Null)
}
fn open_sh(eid: &str) -> (Core, Fields) {
    let (mut c, mut f) = world(eid, json!({"cmd": "sh"}));
    let r = call(&mut c, &mut f, eid, "open", json!({"id": "o1"}));
    assert_eq!(r["status"], "ok", "{r}");
    (c, f)
}
fn say(c: &mut Core, f: &mut Fields, eid: &str, id: &str, text: &str) -> J { call(c, f, eid, "send", json!({"id": id, "text": text, "quiet_ms": 250})) }

#[test]
fn a_shell_keeps_its_directory_and_its_variables_between_sends() {
    let (mut c, mut f) = open_sh("Channel:state");
    say(&mut c, &mut f, "Channel:state", "s1", "cd /");
    assert_eq!(say(&mut c, &mut f, "Channel:state", "s2", "pwd")["stdout"], "/\n");
    say(&mut c, &mut f, "Channel:state", "s3", "export CH_STATE_X=kept");
    assert_eq!(say(&mut c, &mut f, "Channel:state", "s4", "echo $CH_STATE_X")["stdout"], "kept\n");
    call(&mut c, &mut f, "Channel:state", "close", json!({"id": "c1"}));
}

#[test]
fn a_receipt_carries_only_what_arrived_since_the_last_one_and_stderr_is_apart() {
    let (mut c, mut f) = open_sh("Channel:parts");
    assert_eq!(say(&mut c, &mut f, "Channel:parts", "s1", "echo one")["stdout"], "one\n");
    let r = say(&mut c, &mut f, "Channel:parts", "s2", "echo two; echo bad 1>&2");
    assert_eq!(r["stdout"], "two\n", "not one again: {r}");
    assert_eq!(r["stderr"], "bad\n", "{r}");
    assert_eq!(r["id"], "s2");
    assert_eq!(r["status"], "ok");
    call(&mut c, &mut f, "Channel:parts", "close", json!({"id": "c1"}));
}

#[test]
fn until_waits_for_a_slow_answer_that_quiet_would_have_missed() {
    let (mut c, mut f) = open_sh("Channel:until");
    let r = call(&mut c, &mut f, "Channel:until", "send", json!({"id": "s1", "text": "sleep 1; echo ready", "until": "ready", "quiet_ms": 100, "timeout_s": 10}));
    assert_eq!(r["stdout"], "ready\n", "{r}");
    assert_eq!(r["matched"], true, "{r}");
    call(&mut c, &mut f, "Channel:until", "close", json!({"id": "c1"}));
}

#[test]
fn a_send_that_runs_out_of_time_says_so_and_returns_what_there_is() {
    let (mut c, mut f) = open_sh("Channel:slow");
    let t = std::time::Instant::now();
    let r = call(&mut c, &mut f, "Channel:slow", "send", json!({"id": "s1", "text": "echo started; sleep 5", "until": "never", "timeout_s": 1}));
    assert_eq!(r["status"], "timeout", "{r}");
    assert!(r["stdout"].as_str().unwrap().contains("started"), "{r}");
    assert!(t.elapsed().as_secs() < 4, "it did not wait for the sleep");
    call(&mut c, &mut f, "Channel:slow", "close", json!({"id": "c1"}));
}

#[test]
fn a_program_that_exits_is_told_with_its_code_and_the_channel_is_then_closed() {
    let (mut c, mut f) = open_sh("Channel:exit");
    let r = say(&mut c, &mut f, "Channel:exit", "s1", "exit 3");
    assert_eq!(r["status"], "exited", "{r}");
    assert_eq!(r["rc"], 3, "{r}");
    let r2 = say(&mut c, &mut f, "Channel:exit", "s2", "echo hi");
    assert_eq!(r2["status"], "error", "{r2}");
    assert!(r2["head"].as_str().unwrap().contains("open"), "a send to a closed channel says to open it: {r2}");
}

#[test]
fn close_ends_the_program_and_the_channel_can_be_opened_again() {
    let (mut c, mut f) = open_sh("Channel:again");
    let r = call(&mut c, &mut f, "Channel:again", "close", json!({"id": "c1"}));
    assert_eq!(r["status"], "ok", "{r}");
    assert_eq!(say(&mut c, &mut f, "Channel:again", "s1", "echo x")["status"], "error", "no send after close");
    assert_eq!(call(&mut c, &mut f, "Channel:again", "open", json!({"id": "o2"}))["status"], "ok", "and it opens again");
    assert_eq!(say(&mut c, &mut f, "Channel:again", "s2", "echo y")["stdout"], "y\n");
    call(&mut c, &mut f, "Channel:again", "close", json!({"id": "c2"}));
}

#[test]
fn the_refusals_say_what_to_do() {
    let (mut c, mut f) = world("Channel:ref", json!({}));
    let r = call(&mut c, &mut f, "Channel:ref", "send", json!({"id": "s1", "text": "echo x"}));
    assert!(r["status"] == "error" && r["head"].as_str().unwrap().contains("open"), "send before open: {r}");
    let r = call(&mut c, &mut f, "Channel:ref", "open", json!({"id": "o1"}));
    assert!(r["status"] == "error" && r["head"].as_str().unwrap().contains("cmd"), "open needs a cmd: {r}");
    let r = call(&mut c, &mut f, "Channel:ref", "open", json!({"id": "o2", "cmd": ["no-such-program-xyz"]}));
    assert_eq!(r["status"], "error", "{r}");
    assert_eq!(r["rc"], 127, "a program that does not start: {r}");
    let r = call(&mut c, &mut f, "Channel:ref", "open", json!({"id": "o3", "cmd": "sh"}));
    assert_eq!(r["status"], "ok", "{r}");
    let r = call(&mut c, &mut f, "Channel:ref", "open", json!({"id": "o4", "cmd": "sh"}));
    assert!(r["status"] == "error" && r["head"].as_str().unwrap().contains("already"), "open twice: {r}");
    call(&mut c, &mut f, "Channel:ref", "close", json!({"id": "c1"}));
}

#[test]
fn an_entity_script_never_opens_a_channel() {
    let (mut c, mut f) = world("Channel:scr", json!({"cmd": "sh"}));
    put(&mut c, &mut f, "Channel:scr", "open", json!({"id": "o1"}), "script:x");
    land(&mut c, &mut f);
    let r = c.docs["Channel:scr"].props.get("open_result").cloned().unwrap_or(J::Null);
    assert!(r["head"].as_str().unwrap_or("").contains("refused"), "{r}");
}

#[test]
fn a_named_secret_is_masked_in_what_comes_back() {
    std::env::set_var("CH_SECRET_TEST_1143", "supersecretvalue-1143");
    let (mut c, mut f) = world("Channel:sec", json!({"cmd": "sh", "env_from": {"TOKEN": "CH_SECRET_TEST_1143"}}));
    assert_eq!(call(&mut c, &mut f, "Channel:sec", "open", json!({"id": "o1"}))["status"], "ok");
    let r = say(&mut c, &mut f, "Channel:sec", "s1", "echo $TOKEN");
    assert!(!r["stdout"].as_str().unwrap().contains("supersecretvalue"), "the value is masked: {r}");
    call(&mut c, &mut f, "Channel:sec", "close", json!({"id": "c1"}));
}

#[test]
fn read_collects_what_a_program_said_on_its_own() {
    let (mut c, mut f) = world("Channel:read", json!({"cmd": ["sh", "-c", "sleep 0.3; echo unasked; sleep 30"]}));
    assert_eq!(call(&mut c, &mut f, "Channel:read", "open", json!({"id": "o1"}))["status"], "ok");
    let r = call(&mut c, &mut f, "Channel:read", "read", json!({"id": "r1", "until": "unasked", "timeout_s": 5}));
    assert_eq!(r["stdout"], "unasked\n", "{r}");
    call(&mut c, &mut f, "Channel:read", "close", json!({"id": "c1"}));
}
