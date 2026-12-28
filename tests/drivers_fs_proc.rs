//! The stdlib drivers (#1044): fs reads as asynchronous getter built-ins; `Store.run` is an effect run by the engine
//! off its lock, its receipt landing as `<verb>_result`; entity scripts never trigger one.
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
PROP Store.run_rc: number
PROP Store.run_result: object
PROP Store.run: text
File.text getter: read(this.path) if this.path else None
File.info getter: stat(this.path) if this.path else None
Dir.names getter: [e['name'] for e in (listdir(this.path) or [])] if this.path else []
Command.kind getter: 'command'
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
fn files_are_read_listed_and_statted_by_getters() {
    let d = dir();
    std::fs::write(d.join("a.txt"), "hello").unwrap();
    std::fs::create_dir(d.join("sub")).unwrap();
    let (mut c, mut f) = world(&d);
    c.load("File:a".into(), "File".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    c.load("Dir:root".into(), "Dir".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "File:a", "path", json!("a.txt"), "person");               // relative: the seat's folder
    put(&mut c, &mut f, "Dir:root", "path", json!(d.to_str().unwrap()), "person");
    land(&mut c, &mut f);
    assert_eq!(c.docs["File:a"].props["text"], json!("hello"));
    assert_eq!(c.docs["File:a"].props["info"]["size"], json!(5));
    assert_eq!(c.docs["Dir:root"].props["names"], json!(["a.txt", "sub"]));
}

#[test]
fn a_store_write_is_an_effect_with_a_receipt_and_scripts_are_refused() {
    let d = dir();
    let (mut c, mut f) = world(&d);
    c.load("Store:n".into(), "Store".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "Store:n", "run", json!({"id": "w1", "sql": "select 1"}), "person");
    assert_eq!(c.docs["Store:n"].props["run"], json!(""));                          // the slot is consumed at once
    land(&mut c, &mut f);
    assert_eq!(c.docs["Store:n"].props["run_result"]["id"], json!("w1"));           // no store attached here: the receipt says so (rc 2)
    assert_eq!(c.docs["Store:n"].props["run_rc"], json!(2));
    put(&mut c, &mut f, "Store:n", "run", json!({"id": "w2", "sql": "select 1"}), "script:Component:x");
    assert_eq!(c.docs["Store:n"].props["run_result"]["id"], json!("w2"));
    assert_eq!(c.docs["Store:n"].props["run_result"]["head"], json!("refused: entity scripts and peers don't run effects"));
}

#[test]
fn the_effect_verbs_of_the_peers_are_not_driver_verbs() {
    // Command, Channel, Cron, Fetch and SqlQuery are graphlink peers' graphs (#1143): a write of `run` on a Command entity is a plain property write
    assert!(!cliffvm::drivers::VERBS.iter().any(|(c, _)| ["Command", "Channel", "Cron", "Fetch", "SqlQuery", "File"].contains(c)));
    let d = dir();
    let (mut c, mut f) = world(&d);
    c.load("Command:n".into(), "Command".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    let out = d.join("n.txt");
    put(&mut c, &mut f, "Command:n", "run", json!({"id": "w1", "cmd": ["sh", "-c", format!("echo x > {}", out.display())]}), "person");
    land(&mut c, &mut f);
    assert!(!out.exists(), "nothing ran");
    assert!(c.docs["Command:n"].props.get("run_result").is_none());
}

// ---- a temporary folder is a folder like any other (the operator, 2026-12-15: the guard of 2026-11-12 is removed) ----

#[test]
fn the_seats_own_folder_may_be_a_temporary_one_and_reading_a_temporary_file_is_fine() {
    let d = dir();                                          // a throwaway seat's data folder lives under the OS temp dir
    std::fs::write(d.join("ok.txt"), "fine").unwrap();
    let (mut c, mut f) = world(&d);
    c.load("File:ok".into(), "File".into(), json!({"path": d.join("ok.txt").to_str().unwrap()}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    land(&mut c, &mut f);
    assert_eq!(c.docs["File:ok"].props["text"], json!("fine"));
}

#[test]
fn a_path_is_folded_by_its_text_dots_doubled_slashes_and_all() {
    use cliffvm::drivers::resolve;
    use std::path::{Path, PathBuf};
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let s = Path::new("/seat");
    assert_eq!(resolve(s, "a/./b/../c//d"), PathBuf::from("/seat/a/c/d"));
    assert_eq!(resolve(s, "../x"), PathBuf::from("/x"));
    assert_eq!(resolve(s, "/../../x/"), PathBuf::from("/x"), "above the top of the disk stays at the top; a trailing slash goes");
    assert_eq!(resolve(s, "/a/b/.."), PathBuf::from("/a"));
    assert_eq!(resolve(s, "~"), home);
    assert_eq!(resolve(s, "~/a/../b"), home.join("b"));
    assert_eq!(resolve(s, "~//./b"), home.join("b"));
    assert_eq!(resolve(s, "."), PathBuf::from("/seat"));
}

#[test]
fn a_file_is_read_through_a_path_that_goes_down_and_back_up() {
    let d = dir();
    std::fs::write(d.join("a.txt"), "hello").unwrap();
    let (mut c, mut f) = world(&d);
    c.load("File:a".into(), "File".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "File:a", "path", json!("nowhere/../a.txt"), "person");   // nowhere is no folder: only the folded path is there
    land(&mut c, &mut f);
    assert_eq!(c.docs["File:a"].props["text"], json!("hello"));
}

// ---- a ranged read: `read(path, from, len)` (bytes; a negative `from` counts from the end; a character cut by the range is dropped) ----

const RANGE_PACK: &str = "PACK std 1
File.text getter: read(this.path) if this.path else None
File.from_n getter: this.from_n
File.len_n getter: this.len_n
File.piece getter: read(this.path, this.from_n, this.len_n) if this.len_n != None else (read(this.path, this.from_n) if this.from_n != None else None)
File.nbytes getter: bytes(this.text) if this.text != None else None
";

fn piece(content: &[u8], from: J, len: J) -> J {
    let d = dir();
    std::fs::write(d.join("r.txt"), content).unwrap();
    let mut f = Fields::goalgraph();
    f.set_pack("std", RANGE_PACK).unwrap();
    let mut c = Core::new();
    c.store = Some(Store::io_only(d.to_str().unwrap()));
    c.load("File:r".into(), "File".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "File:r", "path", json!("r.txt"), "person");
    if !len.is_null() { put(&mut c, &mut f, "File:r", "len_n", len, "person"); }
    if !from.is_null() { put(&mut c, &mut f, "File:r", "from_n", from, "person"); }
    land(&mut c, &mut f);
    c.docs["File:r"].props["piece"].clone()
}

#[test]
fn a_range_of_a_file_is_read_by_byte_offset_and_length() {
    assert_eq!(piece(b"0123456789", json!(2), json!(3)), json!("234"));
    assert_eq!(piece(b"0123456789", json!(7), J::Null), json!("789"), "no length: to the end");
    assert_eq!(piece(b"0123456789", json!(0), json!(4)), json!("0123"));
    assert_eq!(piece(b"0123456789", json!(8), json!(100)), json!("89"), "a length past the end stops at the end");
}

#[test]
fn a_negative_offset_counts_from_the_end() {
    assert_eq!(piece(b"0123456789", json!(-3), J::Null), json!("789"));
    assert_eq!(piece(b"0123456789", json!(-4), json!(2)), json!("67"));
    assert_eq!(piece(b"0123456789", json!(-100), json!(2)), json!("01"), "before the start: the start");
}

#[test]
fn a_range_past_the_end_or_of_no_length_is_the_empty_text() {
    assert_eq!(piece(b"0123456789", json!(10), json!(5)), json!(""));
    assert_eq!(piece(b"0123456789", json!(50), J::Null), json!(""));
    assert_eq!(piece(b"0123456789", json!(2), json!(0)), json!(""));
}

#[test]
fn a_character_cut_by_the_range_is_dropped_not_replaced() {
    let s = "a\u{e9}b\u{4e2d}c".as_bytes();                       // a, e-acute (2 bytes), b, a 3-byte character, c: 8 bytes
    assert_eq!(s.len(), 8);
    assert_eq!(piece(s, json!(2), json!(6)), json!("b\u{4e2d}c"), "starting inside e-acute: its tail byte is dropped");
    assert_eq!(piece(s, json!(0), json!(5)), json!("a\u{e9}b"), "ending inside the 3-byte character: its head bytes are dropped");
    assert_eq!(piece(s, json!(-4), json!(3)), json!("\u{4e2d}"), "a whole character in the middle");
    assert_eq!(piece(s, json!(1), json!(2)), json!("\u{e9}"));
}

#[test]
fn a_whole_file_read_is_unchanged_and_bytes_counts_utf8() {
    let d = dir();
    std::fs::write(d.join("w.txt"), "a\u{e9}\u{4e2d}").unwrap();
    let (mut c, mut f) = {
        let mut f = Fields::goalgraph();
        f.set_pack("std", RANGE_PACK).unwrap();
        let mut c = Core::new();
        c.store = Some(Store::io_only(d.to_str().unwrap()));
        (c, f)
    };
    c.load("File:w".into(), "File".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "File:w", "path", json!("w.txt"), "person");
    land(&mut c, &mut f);
    assert_eq!(c.docs["File:w"].props["text"], json!("a\u{e9}\u{4e2d}"));
    assert_eq!(c.docs["File:w"].props["nbytes"], json!(6));
}
