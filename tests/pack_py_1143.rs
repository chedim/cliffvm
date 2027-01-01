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

// ---- py in a birth; folder packs readable as entities -----------------------------------------------------------------------------------------

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn py_in_the_born_props_loads_the_pack_like_a_write() {
    let h = open("born");
    h.born("Pack:mem", "Pack", props(json!({"py": PY})), "person");
    h.pump();
    assert!(h.engine().lock().unwrap().1.has_pack("mem"), "{}", s(&h, "Pack:mem", "error"));
    assert!(s(&h, "Pack:mem", "text").contains("Note.hi getter"));
    assert_eq!(h.get("Pack:mem", "loaded"), json!(true));
    let bad = "class Note:\n    @property\n    def hi(self):\n        return 'x' +\n";
    h.born("Pack:bad", "Pack", props(json!({"py": bad})), "person");
    h.pump();
    assert!(s(&h, "Pack:bad", "error").contains("line 4"), "{}", s(&h, "Pack:bad", "error"));
    assert!(!h.engine().lock().unwrap().1.has_pack("bad"));
}

#[test]
fn a_birth_with_text_and_py_is_refused() {
    let h = open("both");
    h.born("Pack:mem", "Pack", props(json!({"py": PY, "text": C1F})), "person");
    h.pump();
    assert!(s(&h, "Pack:mem", "error").contains("text or py"), "{}", s(&h, "Pack:mem", "error"));
    assert!(!h.engine().lock().unwrap().1.has_pack("mem"), "neither loads");
}

const PROBE: &str = "PACK probe 1\nV.py getter: ${'Pack:fold'}.py\nV.loaded getter: ${'Pack:fold'}.loaded\nV.listed getter: 'Pack:fold' in [str(p) for p in instances('Pack')]\nV.props getter: meta('Pack:fold')['properties']\n";

fn folder(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("packpy-folder-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("fold.c1f"), "PACK fold 1\nNote.hi getter: 'folder'\n").unwrap();
    std::fs::write(d.join("probe.c1f"), PROBE).unwrap();
    d
}
fn boot(store: &std::path::Path, dir: &std::path::Path) -> Host {
    let mut o = Options::new(Some(store.to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_app(dir, true).unwrap();
    h.load_stored_packs();
    h.born("V:x", "V", Map::new(), "person");
    h.pump();
    h
}

#[test]
fn a_folder_pack_is_readable_as_an_entity_and_nothing_is_stored() {
    let dir = folder("read");
    let store = dir.join("seat.sqlite3");
    let h = boot(&store, &dir);
    assert_eq!(s(&h, "V:x", "py"), cliffvm::pyc1f::c1f_to_python("PACK fold 1\nNote.hi getter: 'folder'\n").unwrap());
    assert_eq!(h.get("V:x", "loaded"), json!(true));
    assert_eq!(h.get("V:x", "listed"), json!(true));
    let props = h.get("V:x", "props").to_string();
    assert!(props.contains("py") && props.contains("text") && props.contains("loaded"), "{props}");
    assert!(!h.rows().contains_key("Pack:fold"), "a read stores nothing");
}

#[test]
fn a_write_to_a_folder_pack_replaces_it_and_a_restart_shows_the_replacement() {
    let dir = folder("replace");
    let store = dir.join("seat.sqlite3");
    {
        let h = boot(&store, &dir);
        mk(&h, "fold");
        h.write("Pack:fold", "py", json!(PY.replace("hello", "mine")), "person");
        h.pump();
        h.born("Note:a", "Note", Map::new(), "person");
        h.pump();
        assert_eq!(h.get("Note:a", "hi"), json!("mine"), "{}", s(&h, "Pack:fold", "error"));
    }
    let h = boot(&store, &dir);
    h.born("Note:a", "Note", Map::new(), "person");
    h.pump();
    assert_eq!(h.get("Note:a", "hi"), json!("mine"), "the stored entity replaces the file's pack again");
    assert!(s(&h, "V:x", "py").contains("mine"));
}
