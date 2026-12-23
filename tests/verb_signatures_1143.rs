//! Verb signatures (docs/cliffvm.md in membrane, "Verb signatures"): a pack declares the arguments of a driver verb,
//! `VERB Command.run(cmd: list of text, quiet: bool = false)`; a write of the verb that does not match is refused with a receipt that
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
Command.kind getter: 'command'
Dir.kind getter: 'dir'
-- what it does: the program is run
VERB Command.run(cmd: list of text, quiet: bool = false)
VERB Command.stop(on: Dir)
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
fn command(c: &mut Core, f: &mut Fields, eid: &str) {
    c.load(eid.into(), "Command".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(c, 1.0, &mut s);
}

#[test]
fn a_declaration_loads_and_a_bad_one_is_refused_by_the_loader() {
    let d = dir();
    assert!(world(&d, PACK).is_ok());
    for (bad, said) in [
        ("PACK sig 1\nVERB Command.run(cmd: nonsense)\n", "unknown type `nonsense`"),
        ("PACK sig 1\nVERB Command.run(cmd: list of text, cmd: list of text)\n", "twice"),
        ("PACK sig 1\nVERB Command.run(cmd: list of text\n", "closing"),
        ("PACK sig 1\nVERB Command.edit(cmd: list of text)\n", "no driver verb"),
        ("PACK sig 1\nVERB Command.run(quiet: bool = false, cmd: list of text)\n", "is after an optional one"),
        ("PACK sig 1\nVERB Command.run(cmd: list of text)\nVERB Command.run(cmd: list of text)\n", "declared twice"),
    ] {
        let e = world(&d, bad).err().unwrap_or_else(|| panic!("`{bad}` loaded"));
        assert!(e.contains(said), "`{bad}`: {e}");
    }
}

#[test]
fn a_write_that_matches_the_signature_runs() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    command(&mut c, &mut f, "Command:n");
    put(&mut c, &mut f, "Command:n", "run", json!({"id": "w1", "cmd": ["sh", "-c", &format!("printf 'hi\\n' > {}", d.join("n.txt").display())]}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(d.join("n.txt")).unwrap(), "hi\n");
    assert_eq!(c.docs["Command:n"].props["run_rc"], json!(0));
}

#[test]
fn a_write_that_does_not_match_is_refused_with_the_argument_named_and_nothing_runs() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    command(&mut c, &mut f, "Command:n");
    let touch = json!(["sh", "-c", &format!("echo x > {}", d.join("n.txt").display())]);
    for (v, said) in [
        (json!({"id": "a"}), "missing the argument `cmd`"),
        (json!({"id": "b", "cmd": 5}), "`cmd` is not a list"),
        (json!({"id": "c", "cmd": touch, "mode": "z"}), "unknown argument `mode`"),
        (json!({"id": "d", "cmd": touch, "quiet": "yes"}), "`quiet` is not a bool"),
    ] {
        put(&mut c, &mut f, "Command:n", "run", v);
        let r = &c.docs["Command:n"].props["run_result"];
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
    command(&mut c, &mut f, "Command:a");
    c.load("Command:b".into(), "Command".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    c.load("Dir:x".into(), "Dir".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    let mut s = 0; f.rebuild(&mut c, 1.0, &mut s);
    put(&mut c, &mut f, "Command:a", "stop", json!({"id": "m1", "on": "Dir:nowhere"}));
    let r = c.docs["Command:a"].props["stop_result"].clone();
    assert!(r["head"].as_str().unwrap().contains("`on` is not an existing Dir"), "{r}");
    put(&mut c, &mut f, "Command:a", "stop", json!({"id": "m2", "on": "Command:b"}));
    let r = c.docs["Command:a"].props["stop_result"].clone();
    assert!(r["head"].as_str().unwrap().contains("`on` is not an existing Dir"), "an entity of another class: {r}");
}

#[test]
fn a_verb_with_no_declaration_is_written_as_before() {
    let d = dir();
    let (mut c, mut f) = world(&d, "PACK sig 1\nCommand.kind getter: 'command'\n").unwrap();
    command(&mut c, &mut f, "Command:n");
    put(&mut c, &mut f, "Command:n", "run", json!({"id": "w1", "cmd": ["sh", "-c", &format!("printf 'hi\\n' > {}", d.join("n.txt").display())], "anything": 1}));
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
    h.load_pack("sig", &format!("{PACK}Command.vlist getter: meta(this.eid)['verbs']\nDir.vlist getter: meta(this.eid)['verbs']\n")).unwrap();
    h.born("Command:n", "Command", Default::default(), "person");
    h.born("Dir:d", "Dir", Default::default(), "person");
    h.rebuild();
    assert_eq!(h.get("Command:n", "vlist"), json!([
        {"verb": "run", "doc": "what it does: the program is run", "args": [
            {"name": "cmd", "type": "list of text", "required": true, "default": null},
            {"name": "quiet", "type": "bool", "required": false, "default": false}],
         "schema": {"type": "object", "properties": {
            "cmd": {"type": "array", "description": "list of text"}, "quiet": {"type": "boolean", "description": "bool, default false"},
            "why": {"type": "string", "description": "why you call it"}, "context": {"type": "string", "description": "what comes of it, for the entity you go back to"}},
            "required": ["cmd", "why"]}},
        {"verb": "stop", "doc": "", "args": [{"name": "on", "type": "Dir", "required": true, "default": null}],
         "schema": {"type": "object", "properties": {
            "on": {"type": "string", "description": "an existing Dir: its id"},
            "why": {"type": "string", "description": "why you call it"}, "context": {"type": "string", "description": "what comes of it, for the entity you go back to"}},
            "required": ["on", "why"]}}]));
    assert_eq!(h.get("Dir:d", "vlist"), json!([]), "a class with no declaration has none");
}

#[test]
fn a_declared_verb_without_an_id_gets_one_and_why_and_context_pass_the_check() {
    let d = dir();
    let (mut c, mut f) = world(&d, PACK).unwrap();
    command(&mut c, &mut f, "Command:n");
    put(&mut c, &mut f, "Command:n", "run", json!({"cmd": ["sh", "-c", &format!("printf 'hi\\n' > {}", d.join("n.txt").display())], "why": "to note it", "context": "next: read it"}));
    land(&mut c, &mut f);
    assert_eq!(std::fs::read_to_string(d.join("n.txt")).unwrap(), "hi\n");
    let r = &c.docs["Command:n"].props["run_result"];
    assert!(r["id"].as_str().map_or(false, |i| i.starts_with("run-")), "the receipt carries the id the engine gave: {r}");
    assert_eq!(c.docs["Command:n"].props["run_rc"], json!(0));
    // a value that is still wrong is refused as before, with why and context beside it
    put(&mut c, &mut f, "Command:n", "run", json!({"cmd": 5, "why": "x"}));
    assert!(c.docs["Command:n"].props["run_result"]["head"].as_str().unwrap().contains("`cmd` is not a list"));
}
