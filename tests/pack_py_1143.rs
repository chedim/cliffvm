//! `Pack:<name>.py` (docs/python-c1f.md, "A pack as Python"): the Python view of a pack. Read = the c1f the pack runs as Python; write = the Python made c1f and
//! written to `text` as a write to `text` would be; a Python the transpiler refuses sets `error` and changes nothing else.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn open(tag: &str) -> Host {
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("packpy-{tag}-{}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    Host::open(o).unwrap()
}
fn mk(h: &Host, name: &str) { h.born(&format!("Pack:{name}"), "Pack", Map::new(), "person"); }
fn s(h: &Host, eid: &str, prop: &str) -> String { h.get(eid, prop).as_str().unwrap_or("").to_string() }

const C1F: &str = "PACK mem 1\nNote.hi getter: 'hello'\n";
const PY: &str = "class Note:\n    @property\n    def hi(self):\n        return 'hello'\n";

#[test]
fn the_py_of_a_pack_is_its_c1f_as_python() {
    let h = open("read");
    mk(&h, "mem");
    h.write("Pack:mem", "text", json!(C1F), "person");
    h.pump();
    let want = cliffvm::pyc1f::c1f_to_python(C1F).unwrap();
    assert_eq!(s(&h, "Pack:mem", "py"), want);
    assert!(want.contains("def hi"), "{want}");
}

#[test]
fn writing_py_loads_the_pack_as_a_write_to_text_does() {
    let h = open("write");
    mk(&h, "mem");
    h.write("Pack:mem", "py", json!(PY), "person");
    h.pump();
    assert!(h.engine().lock().unwrap().1.has_pack("mem"), "the Python loaded the pack");
    assert!(s(&h, "Pack:mem", "text").contains("Note.hi getter"), "text holds the c1f the transpiler made: {}", s(&h, "Pack:mem", "text"));
    assert_eq!(h.get("Pack:mem", "loaded"), json!(true));
    assert_eq!(s(&h, "Pack:mem", "good_text"), s(&h, "Pack:mem", "text"));
    assert_eq!(h.get("Pack:mem", "error"), J::Null);
    h.born("Note:a", "Note", Map::new(), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "hi"), json!("hello"), "the pack runs");
    // a hot reload: another Python replaces the pack
    h.write("Pack:mem", "py", json!(PY.replace("hello", "bye")), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "hi"), json!("bye"));
    assert!(s(&h, "Pack:mem", "py").contains("bye"), "py shows the pack that runs");
}

#[test]
fn a_python_the_transpiler_refuses_sets_error_and_changes_nothing_else() {
    let h = open("refuse");
    mk(&h, "mem");
    h.write("Pack:mem", "py", json!(PY), "person");
    h.pump();
    let text = s(&h, "Pack:mem", "text");
    let bad = "class Note:\n    @property\n    def hi(self):\n        return 'x' +\n";
    h.write("Pack:mem", "py", json!(bad), "person");
    h.pump();
    let err = s(&h, "Pack:mem", "error");
    assert!(err.contains("line 4"), "the position is in the model's Python: {err}");
    assert_eq!(s(&h, "Pack:mem", "text"), text, "text is as it was");
    assert_eq!(h.get("Pack:mem", "loaded"), json!(true), "the old pack still runs");
    assert_eq!(s(&h, "Pack:mem", "py"), bad, "py keeps what the model wrote, so the positions read against it");
    h.born("Note:a", "Note", Map::new(), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "hi"), json!("hello"));
    // a good Python clears it
    h.write("Pack:mem", "py", json!(PY), "person");
    h.pump();
    assert_eq!(h.get("Pack:mem", "error"), J::Null);
}

#[test]
fn a_refusal_of_the_engine_is_told_with_the_line_of_the_python() {
    let h = open("engine");
    mk(&h, "mem");
    h.write("Pack:mem", "py", json!(PY), "person");
    h.pump();
    // the PACK line names another pack: the loader refuses, the old pack keeps running
    let other = format!("pack('other', '1')\n{PY}");
    h.write("Pack:mem", "py", json!(other), "person");
    h.pump();
    let err = s(&h, "Pack:mem", "error");
    assert!(err.contains("other"), "{err}");
    assert_eq!(h.get("Pack:mem", "loaded"), json!(true));
    h.born("Note:a", "Note", Map::new(), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "hi"), json!("hello"), "the refused text keeps the old pack running");
}

#[test]
fn an_entity_with_no_text_reads_the_pack_that_runs() {
    let h = open("textless");
    h.load_pack("mem", C1F).unwrap();      // a pack of the folder: no text on any entity
    mk(&h, "mem");
    h.write("Pack:mem", "privileged", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Pack:mem", "text"), J::Null);
    assert_eq!(s(&h, "Pack:mem", "py"), cliffvm::pyc1f::c1f_to_python(C1F).unwrap());
}

#[test]
fn a_setter_of_the_door_writes_py_the_same_way() {
    let h = open("setter");
    h.born("Pack:door", "Pack", [("privileged".to_string(), json!(true)), ("text".to_string(), json!("PACK door 1\nTrig.go on-setter w:\n  ALWAYS: Pack:mem.py = this.go\n"))].into_iter().collect(), "person");
    mk(&h, "mem");
    h.born("Trig:t", "Trig", Map::new(), "person");
    h.write("Trig:t", "go", json!(PY), "person");
    h.pump();
    assert!(h.engine().lock().unwrap().1.has_pack("mem"), "the setter's write of py loaded the pack: {}", s(&h, "Pack:mem", "error"));
    assert_eq!(h.get("Pack:mem", "loaded"), json!(true));
    h.write("Trig:t", "go", json!("class Note:\n    @property\n    def hi(self):\n        return 'x' +\n"), "person");
    h.pump();
    assert!(s(&h, "Pack:mem", "error").contains("line 4"), "{}", s(&h, "Pack:mem", "error"));
}
