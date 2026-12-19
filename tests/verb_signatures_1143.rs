//! Verb signatures (docs/cliffvm.md in membrane, "Verb signatures"): a pack declares the arguments of a driver verb,
//! `VERB File.write(content: text, append: bool = false)`; a write of the verb that does not match is refused with a receipt that
//! names the argument, and a verb with no declaration is written as before.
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
    let d = std::env::temp_dir().join(format!("verbsig-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PACK: &str = "PACK sig 1
File.kind getter: 'file'
Dir.kind getter: 'dir'
-- what it does: the file's text is written
VERB File.write(content: text, append: bool = false)
VERB File.move(to: File)
";

fn world(d: &std::path::Path, pack: &str) -> Result<(Core, Fields), String> {
    let mut f = Fields::goalgraph();
    f.set_pack("sig", pack)?;
    let mut c = Core::new();
    c.store = Some(Store::io_only(d.to_str().unwrap()));
    Ok((c, f))
}
fn put(c: &mut Core, f: &mut Fields, eid: &str, p: &str, v: J) {
    let w = Write { eid: eid.into(), prop: p.into(), new: v, old: J::Null, writer: "person".into(), chain: json!({}), seq: 9 };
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
fn file(c: &mut Core, f: &mut Fields, eid: &str, path: &str) {
    c.load(eid.into(), "File".into(), json!({"path": path}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(c, 1.0, &mut s);
}

#[test]
fn a_declaration_loads_and_a_bad_one_is_refused_by_the_loader() {
    let d = dir();
    assert!(world(&d, PACK).is_ok());
    for (bad, said) in [
        ("PACK sig 1\nVERB File.write(content: nonsense)\n", "unknown type `nonsense`"),
        ("PACK sig 1\nVERB File.write(content: text, content: text)\n", "twice"),
        ("PACK sig 1\nVERB File.write(content: text\n", "closing"),
        ("PACK sig 1\nVERB File.edit(content: text)\n", "no driver verb"),
        ("PACK sig 1\nVERB File.write(append: bool = false, content: text)\n", "is after an optional one"),
        ("PACK sig 1\nVERB File.write(content: text)\nVERB File.write(content: text)\n", "declared twice"),
    ] {
        let e = world(&d, bad).err().unwrap_or_else(|| panic!("`{bad}` loaded"));
        assert!(e.contains(said), "`{bad}`: {e}");
    }
}

#[test]
fn a_write_that_matches_the_signature_runs() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    file(&mut c, &mut f, "File:n", "n.txt");
    put(&mut c, &mut f, "File:n", "write", json!({"id": "w1", "content": "hi\n"}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(d.join("n.txt")).unwrap(), "hi\n");
    assert_eq!(c.docs["File:n"].props["write_rc"], json!(0));
}

#[test]
fn a_write_that_does_not_match_is_refused_with_the_argument_named_and_nothing_runs() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    file(&mut c, &mut f, "File:n", "n.txt");
    for (v, said) in [
        (json!({"id": "a"}), "missing the argument `content`"),
        (json!({"id": "b", "content": 5}), "`content` is not text"),
        (json!({"id": "c", "content": "x", "mode": "z"}), "unknown argument `mode`"),
        (json!({"id": "d", "content": "x", "append": "yes"}), "`append` is not a bool"),
    ] {
        put(&mut c, &mut f, "File:n", "write", v);
        let r = &c.docs["File:n"].props["write_result"];
        assert_eq!(r["rc"], json!(2), "{r}");
        assert!(r["head"].as_str().unwrap().contains(said), "{r}");
    }
    land(&mut c, &mut f);
    assert!(!d.join("n.txt").exists(), "a refused write ran nothing");
}

#[test]
fn an_argument_of_a_class_is_an_existing_entity_that_holds_the_class() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    std::fs::write(d.join("a.txt"), "a").unwrap();
    file(&mut c, &mut f, "File:a", "a.txt");
    file(&mut c, &mut f, "File:b", "b.txt");
    c.load("Dir:x".into(), "Dir".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "File:a", "move", json!({"id": "m1", "to": "File:nowhere"}));
    let r = c.docs["File:a"].props["move_result"].clone();
    assert!(r["head"].as_str().unwrap().contains("`to` is not an existing File"), "{r}");
    put(&mut c, &mut f, "File:a", "move", json!({"id": "m2", "to": "Dir:x"}));
    let r = c.docs["File:a"].props["move_result"].clone();
    assert!(r["head"].as_str().unwrap().contains("`to` is not an existing File"), "an entity of another class: {r}");
    assert!(d.join("a.txt").exists());
}

#[test]
fn a_verb_with_no_declaration_is_written_as_before() {
    let d = dir();
    let (mut c, mut f) = world(&d, "PACK sig 1\nFile.kind getter: 'file'\n").unwrap();
    file(&mut c, &mut f, "File:n", "n.txt");
    put(&mut c, &mut f, "File:n", "write", json!({"id": "w1", "content": "hi\n", "anything": 1}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(d.join("n.txt")).unwrap(), "hi\n");
}

const TYPED: &str = "PACK typed 1\nPROP Box.n: number\nPROP Box.on: bool\nPROP Box.tags: list of text\nPROP Box.owner: Person\nBox.kind getter: 'box'\nPerson.kind getter: 'person'\n";

fn typed_host() -> cliffvm::host::Host {
    use cliffvm::host::{Host, Options};
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("typed", TYPED).unwrap();
    h.born("Box:a", "Box", Default::default(), "person");
    h.born("Person:p", "Person", Default::default(), "person");
    h.rebuild();
    h
}

#[test]
fn a_write_of_a_declared_property_with_the_wrong_type_is_refused_and_a_right_one_or_a_clear_is_applied() {
    let h = typed_host();
    h.write("Box:a", "n", json!("abc"), "person");
    h.write("Box:a", "on", json!("yes"), "person");
    h.write("Box:a", "tags", json!(["a", 2]), "person");
    h.write("Box:a", "owner", json!("Person:nobody"), "person");
    for p in ["n", "on", "tags", "owner"] { assert_eq!(h.get("Box:a", p), J::Null, "{p} was refused"); }
    let r = h.get("Box:a", "refused").to_string();
    assert!(r.contains("owner") && r.contains("Person"), "the receipt names the property and the type: {r}");
    h.write("Box:a", "n", json!(3), "person");
    h.write("Box:a", "on", json!(true), "person");
    h.write("Box:a", "tags", json!(["a", "b"]), "person");
    h.write("Box:a", "owner", json!("Person:p"), "person");
    assert_eq!(h.get("Box:a", "n"), json!(3));
    assert_eq!(h.get("Box:a", "on"), json!(true));
    assert_eq!(h.get("Box:a", "tags"), json!(["a", "b"]));
    assert_eq!(h.get("Box:a", "owner"), json!("Person:p"));
    h.write("Box:a", "n", J::Null, "person");
    assert_eq!(h.get("Box:a", "n"), J::Null, "a clear is allowed");
    h.write("Box:a", "other", json!("anything"), "person");
    assert_eq!(h.get("Box:a", "other"), json!("anything"), "an undeclared property takes any value");
}

#[test]
fn meta_lists_the_declared_property_types_and_a_bad_declaration_is_refused_by_the_loader() {
    let h = typed_host();
    h.load_pack("tl", "PACK tl 1\nIMPORT typed 1\nBox.tl getter: meta(this.eid)['types']\n").unwrap();
    h.rebuild();
    let t = h.get("Box:a", "tl");
    assert!(t.as_array().unwrap().contains(&json!({"prop": "n", "type": "number"})) && t.as_array().unwrap().contains(&json!({"prop": "tags", "type": "list of text"})), "{t}");
    let e = h.load_pack("bad", "PACK bad 1\nPROP Box.z: wat\n").err().unwrap();
    assert!(e.contains("unknown type"), "{e}");
    let e = h.load_pack("bad2", "PACK bad2 1\nPROP Box.n: text\nPROP Box.n: number\n").err().unwrap();
    assert!(e.contains("declared twice"), "{e}");
}

#[test]
fn meta_lists_the_getters_nothing_else_reads_as_uncovered() {
    use cliffvm::host::{Host, Options};
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("unc", "PACK unc 1\nBox.raw getter: 1\nBox.rows getter: this.raw + 1\nBox.answer getter: this.rows + 1\nBox.other getter: 7\nBox.ul getter: meta(this.eid)['uncovered']\n").unwrap();
    h.born("Box:a", "Box", Default::default(), "person");
    h.rebuild();
    let u = h.get("Box:a", "ul");
    let mut names: Vec<String> = u.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, vec!["answer", "other", "ul"], "raw and rows are read by another getter, so they are covered: {u}");
}

#[test]
fn meta_lists_the_declared_verbs_of_the_entitys_classes_with_their_arguments_and_doc() {
    use cliffvm::host::{Host, Options};
    let mut o = Options::new(None);
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("sig", &format!("{PACK}File.vlist getter: meta(this.eid)['verbs']\nDir.vlist getter: meta(this.eid)['verbs']\n")).unwrap();
    h.born("File:n", "File", Default::default(), "person");
    h.born("Dir:d", "Dir", Default::default(), "person");
    h.rebuild();
    assert_eq!(h.get("File:n", "vlist"), json!([
        {"verb": "write", "doc": "what it does: the file's text is written", "args": [
            {"name": "content", "type": "text", "required": true, "default": null},
            {"name": "append", "type": "bool", "required": false, "default": false}],
         "schema": {"type": "object", "properties": {
            "content": {"type": "string", "description": "text"}, "append": {"type": "boolean", "description": "bool, default false"},
            "why": {"type": "string", "description": "why you call it"}, "context": {"type": "string", "description": "what comes of it, for the entity you go back to"}},
            "required": ["content", "why"]}},
        {"verb": "move", "doc": "", "args": [{"name": "to", "type": "File", "required": true, "default": null}],
         "schema": {"type": "object", "properties": {
            "to": {"type": "string", "description": "an existing File: its id"},
            "why": {"type": "string", "description": "why you call it"}, "context": {"type": "string", "description": "what comes of it, for the entity you go back to"}},
            "required": ["to", "why"]}}]));
    assert_eq!(h.get("Dir:d", "vlist"), json!([]), "a class with no declaration has none");
}

#[test]
fn a_declared_verb_without_an_id_gets_one_and_why_and_context_pass_the_check() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    file(&mut c, &mut f, "File:n", "n.txt");
    put(&mut c, &mut f, "File:n", "write", json!({"content": "hi\n", "why": "to note it", "context": "next: read it"}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(d.join("n.txt")).unwrap(), "hi\n");
    let r = &c.docs["File:n"].props["write_result"];
    assert!(r["id"].as_str().map_or(false, |i| i.starts_with("write-")), "the receipt carries the id the engine gave: {r}");
    assert_eq!(c.docs["File:n"].props["write_rc"], json!(0));
    // a value that is still wrong is refused as before, with why and context beside it
    put(&mut c, &mut f, "File:n", "write", json!({"content": 5, "why": "x"}));
    assert!(c.docs["File:n"].props["write_result"]["head"].as_str().unwrap().contains("`content` is not text"));
}

#[test]
fn a_file_effect_takes_its_path_from_the_key_when_none_is_written() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    let p = d.join("k.txt").to_string_lossy().to_string();
    let eid = format!("File:{p}");
    c.load(eid.clone(), "File".into(), Default::default(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, &eid, "write", json!({"content": "by key\n", "why": "w"}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "by key\n", "{}", c.docs[&eid].props["write_result"]);
    // a written `path` still wins
    let q = d.join("w.txt").to_string_lossy().to_string();
    put(&mut c, &mut f, &eid, "path", json!(q));
    put(&mut c, &mut f, &eid, "write", json!({"content": "by path\n", "why": "w"}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(&q).unwrap(), "by path\n");
}
