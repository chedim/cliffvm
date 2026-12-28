//! The spec harness (operator 2026-11-12: a c1f test framework; JSON data now, c1f `TEST` blocks later): a spec is
//! {packs, given, writes, expect}; the harness loads the packs, creates the given entities, performs the writes, settles the
//! engine until it is quiet and checks every expectation, reporting each failure with the actual value. No sleeps, no polling.
use cliffvm::spec;
use serde_json::json;

fn pack_file(dir: &std::path::Path, name: &str, text: &str) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(format!("{name}.c1f"));
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_string()
}
fn tmp(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("spec-harness-{}-{}", std::process::id(), tag))
}

const LAMP: &str = "PACK lamp 1\nPROP Lamp.seen: text\nPROP Target.x: text\nLamp.lit getter: this.power == 'on'\nLamp.power on-setter g:\n  WHEN this.power == 'on':\n    this.seen = 'yes'\n";

#[test]
fn a_getter_reading_another_entitys_prop_set_by_a_setter_is_not_one_round_behind() {
    // the person's message goes through a SETTER that writes `Chat:main.last_person`; a getter on ANOTHER entity (Vm) reads it. It must not lag one write.
    let d = tmp("settercross");
    let p = pack_file(&d, "settercross",
        "PACK settercross 1\nPROP Target.x: text\nWriter.go on-setter w:\n  WHEN this.go != None:\n    ('Target:1').x = this.go\nReader.val getter: ${'Target:1'}['x']\n");
    let s = json!({"name": "settercross", "packs": [p],
        "given": [{"eid": "Target:1", "class": "Target", "props": {"x": "a"}}, {"eid": "Reader:1", "class": "Reader", "props": {}}, {"eid": "Writer:1", "class": "Writer", "props": {}}],
        "writes": [{"eid": "Writer:1", "prop": "go", "value": "b"}],
        "expect": [{"eid": "Target:1", "prop": "x", "equals": "b"}, {"eid": "Reader:1", "prop": "val", "equals": "b"}]});
    assert_eq!(spec::run(&s), Vec::<String>::new(), "a getter reading a prop a SETTER wrote must reflect it, not lag one round");
}

#[test]
fn an_unknown_class_read_covers_only_the_readers_own_class() {
    // A read whose receiver class is unknown (`${this.nm}['tag']`) must conserve only the reader's OWN class, never every class's getter of that name: the blanket
    // cover silently swallowed `Vm:<ns>.recall` (the mind's memory) because the page's recall part reads `['recall']` on a dynamically-typed body.
    use cliffvm::fields::Fields;
    let mut f = Fields::goalgraph();
    f.set_pack("cov", "PACK cov 1\nAa.tag getter: 1\nBb.tag getter: 2\nCc.pick getter: ${this.nm}['tag']\n").unwrap();
    let u = f.uncovered_getters();
    assert!(u.contains(&("Aa".to_string(), "tag".to_string())), "Aa.tag is read by nobody: {u:?}");
    assert!(u.contains(&("Bb".to_string(), "tag".to_string())), "a dynamic ['tag'] read in Cc must NOT cover another class's tag: {u:?}");
}

#[test]
fn a_getter_reading_the_same_name_is_still_covered() {
    // the reader's OWN class IS conserved: a `Cc.nm getter: ... Cc.tag`-style read (a bare `['tag']` on Cc) covers Cc.tag.
    use cliffvm::fields::Fields;
    let mut f = Fields::goalgraph();
    f.set_pack("cov", "PACK cov 1\nCc.tag getter: 1\nCc.pick getter: ${this.nm}['tag']\n").unwrap();
    let u = f.uncovered_getters();
    assert!(!u.contains(&("Cc".to_string(), "tag".to_string())), "Cc.pick reads Cc.tag, so Cc.tag is covered: {u:?}");
}

#[test]
fn a_getter_reads_the_live_cell_not_a_stale_derivation_port() {
    // DERIVATION mode (docs/field-as-derivation.md) keeps a derived value's copy in the port store (`engine_values`), refreshed by the host AFTER the round. A
    // getter read DURING the round must read the entity's live cell, not that one-round-stale copy: Memo's reactor saw the PREVIOUS person's message because the
    // notification getter lagged one write.
    let d = tmp("portlag");
    let p = pack_file(&d, "portlag",
        "PACK portlag 1\nPROP Target.x: text\nWriter.go on-setter w:\n  WHEN this.go != None:\n    ('Target:1').x = this.go\nReader.val getter: ${'Target:1'}['x']\n");
    let s = json!({"name": "portlag", "packs": [p],
        "given": [{"eid": "Target:1", "class": "Target", "props": {"x": "a"}}, {"eid": "Reader:1", "class": "Reader", "props": {}}, {"eid": "Writer:1", "class": "Writer", "props": {}}],
        "ports": [{"eid": "Target:1", "prop": "x", "value": "a"}],
        "writes": [{"eid": "Writer:1", "prop": "go", "value": "b"}],
        "expect": [{"eid": "Target:1", "prop": "x", "equals": "b"}, {"eid": "Reader:1", "prop": "val", "equals": "b"}]});
    assert_eq!(spec::run(&s), Vec::<String>::new(), "a getter must read the entity's live cell, not the one-round-stale port copy");
}

#[test]
fn a_passing_spec_passes() {
    let d = tmp("pass");
    let p = pack_file(&d, "lamp", LAMP);
    let s = json!({"name": "a lamp lights", "packs": [p],
        "given": [{"eid": "Lamp:desk", "class": "Lamp", "props": {"power": "off"}}],
        "writes": [{"eid": "Lamp:desk", "prop": "power", "value": "on"}],
        "expect": [{"eid": "Lamp:desk", "prop": "lit", "equals": true}, {"eid": "Lamp:desk", "prop": "seen", "equals": "yes"},
                   {"eid": "Lamp:desk", "prop": "nothing", "none": true}, {"eid": "Lamp:desk", "prop": "power", "contains": "o"}]});
    assert_eq!(spec::run(&s), Vec::<String>::new());
}

#[test]
fn a_failing_expectation_says_what_it_got() {
    let d = tmp("fail");
    let p = pack_file(&d, "lamp", LAMP);
    let s = json!({"name": "x", "packs": [p],
        "given": [{"eid": "Lamp:desk", "class": "Lamp", "props": {"power": "off"}}],
        "writes": [],
        "expect": [{"eid": "Lamp:desk", "prop": "lit", "equals": true}, {"eid": "Lamp:nope", "prop": "lit", "equals": true},
                   {"eid": "Lamp:desk", "prop": "power", "none": true}]});
    let f = spec::run(&s);
    assert_eq!(f.len(), 3, "{f:?}");
    assert!(f[0].contains("Lamp:desk.lit") && f[0].contains("false") && f[0].contains("true"), "{}", f[0]);
    assert!(f[1].contains("Lamp:nope") && f[1].contains("no such entity"), "{}", f[1]);
    assert!(f[2].contains("Lamp:desk.power") && f[2].contains("off"), "{}", f[2]);
}

#[test]
fn a_pack_that_does_not_load_fails_the_spec_with_its_error() {
    let d = tmp("bad");
    let p = pack_file(&d, "bad", "PACK bad 1\nLamp.x getter: this.y +\n");
    let f = spec::run(&json!({"name": "x", "packs": [p], "given": [], "writes": [],
        "expect": [{"eid": "Lamp:d", "prop": "x", "none": true}]}));
    assert_eq!(f.len(), 1);
    assert!(f[0].contains("bad"), "{}", f[0]);
}

#[test]
fn a_spec_without_expectations_is_refused() {
    let f = spec::run(&json!({"name": "empty", "packs": [], "given": [], "writes": []}));
    assert_eq!(f.len(), 1);
    assert!(f[0].contains("expect"), "{}", f[0]);
}

#[test]
fn a_chain_of_getters_settles_from_the_loaded_state() {
    let d = tmp("chain");
    // names sort against the dependency order on purpose: `a` reads `b` reads `c` reads the loaded `x`
    let p = pack_file(&d, "chain", "PACK chain 1\nT.a getter: this.b\nT.b getter: this.c\nT.c getter: this.x\nT.it getter: this.p_it\nT.p_it getter: (concat(this.xs, this.ys) or [None])[0]\n");
    let s = json!({"name": "chain", "packs": [p],
        "given": [{"eid": "T:1", "class": "T", "props": {"x": 5, "xs": ["m"], "ys": []}}],
        "writes": [], "expect": [{"eid": "T:1", "prop": "a", "equals": 5}, {"eid": "T:1", "prop": "it", "equals": "m"}]});
    assert_eq!(spec::run(&s), Vec::<String>::new());
}

#[test]
fn a_getter_reading_instances_of_another_class_settles_from_the_loaded_state() {
    let d = tmp("inst");
    let p = pack_file(&d, "inst", "PACK inst 1\nC.v2 getter: this.v\nT.rows getter: [c.v for c in instances('C')]\nT.first getter: (concat(this.rows, []) or [None])[0]\nT.it getter: this.first\n");
    let s = json!({"name": "inst", "packs": [p],
        "given": [{"eid": "C:1", "class": "C", "props": {"v": 7}}, {"eid": "T:1", "class": "T", "props": {}}],
        "writes": [], "expect": [{"eid": "T:1", "prop": "rows", "equals": [7]}, {"eid": "T:1", "prop": "first", "equals": 7}, {"eid": "T:1", "prop": "it", "equals": 7}]});
    assert_eq!(spec::run(&s), Vec::<String>::new());
}

#[test]
fn an_expectation_can_name_a_path_into_a_property() {
    let d = tmp("path");
    let p = pack_file(&d, "path", "PACK path 1\nR.reply getter: {'status': 200, 'body': {'name': this.n, 'who': None, 'tags': ['a', 'b']}}\n");
    let ok = json!({"name": "path", "packs": [p.clone()],
        "given": [{"eid": "R:1", "class": "R", "props": {"n": "seat"}}], "writes": [],
        "expect": [{"eid": "R:1", "prop": "reply.status", "equals": 200}, {"eid": "R:1", "prop": "reply.body.name", "equals": "seat"},
                   {"eid": "R:1", "prop": "reply.body.who", "none": true}, {"eid": "R:1", "prop": "reply.body.tags.1", "equals": "b"},
                   {"eid": "R:1", "prop": "reply.body.missing.deeper", "none": true}]});
    assert_eq!(spec::run(&ok), Vec::<String>::new());
    let bad = json!({"name": "path", "packs": [p], "given": [{"eid": "R:1", "class": "R", "props": {"n": "seat"}}], "writes": [],
        "expect": [{"eid": "R:1", "prop": "reply.body.name", "equals": "other"}]});
    let f = spec::run(&bad);
    assert_eq!(f.len(), 1);
    assert!(f[0].contains("reply.body.name") && f[0].contains("seat") && f[0].contains("other"), "{}", f[0]);
}

#[test]
fn a_dict_key_that_is_a_getters_name_is_not_a_read_of_it() {
    // `a` builds a dict whose KEY is the getter c's name; c reads b reads a. The key is data, not a read: no cycle.
    let d = tmp("keycycle");
    let p = pack_file(&d, "keycycle", "PACK keycycle 1\nT.a getter: {'c': this.x, 'list': ['c', 'b']}\nT.b getter: this.a\nT.c getter: this.b\n");
    let s = json!({"name": "key", "packs": [p], "given": [{"eid": "T:1", "class": "T", "props": {"x": 5}}], "writes": [],
        "expect": [{"eid": "T:1", "prop": "c.c", "equals": 5}, {"eid": "T:1", "prop": "b.c", "equals": 5}]});
    assert_eq!(spec::run(&s), Vec::<String>::new());
}

#[test]
fn a_read_of_an_entity_by_a_name_is_a_dependency_on_it() {
    // `${id}['name']` names a field by a string: that IS a dependency, and must order a above name.
    let d = tmp("propread");
    let p = pack_file(&d, "propread", "PACK propread 1\nT.c getter: ${this.row}['b']\nT.b getter: this.x + 1\nT.row getter: this.eid\n");
    let s = json!({"name": "propread", "packs": [p], "given": [{"eid": "T:1", "class": "T", "props": {"x": 5}}], "writes": [],
        "expect": [{"eid": "T:1", "prop": "b", "equals": 6}, {"eid": "T:1", "prop": "c", "equals": 6}]});
    assert_eq!(spec::run(&s), Vec::<String>::new());
}

#[test]
fn a_null_expectation_can_ask_why_and_a_failure_shows_the_chain() {
    let d = tmp("nullwhy");
    let p = pack_file(&d, "nullwhy", "PACK nullwhy 1\nT.a getter: this.b + 1\nT.b getter: this.c * 2\nT.c getter: None('no such file')\n");
    let given = json!([{"eid": "T:1", "class": "T", "props": {}}]);
    // the origin's reason is what `null_why` matches (a substring)
    let ok = json!({"name": "why", "packs": [p.clone()], "given": given.clone(), "writes": [],
        "expect": [{"eid": "T:1", "prop": "a", "none": true}, {"eid": "T:1", "prop": "a", "null_why": "no such file"}]});
    assert_eq!(spec::run(&ok), Vec::<String>::new());
    let wrong = json!({"name": "why", "packs": [p.clone()], "given": given.clone(), "writes": [],
        "expect": [{"eid": "T:1", "prop": "a", "null_why": "something else"}]});
    let f = spec::run(&wrong);
    assert_eq!(f.len(), 1);
    assert!(f[0].contains("no such file") && f[0].contains("something else"), "{}", f[0]);
    // an expectation that fails on a null property shows how the null came to be
    let eq = json!({"name": "why", "packs": [p], "given": given, "writes": [],
        "expect": [{"eid": "T:1", "prop": "a", "equals": 1}]});
    let f = spec::run(&eq);
    assert!(f[0].contains("why: a <- b <- c") && f[0].contains("no such file"), "{}", f[0]);
}
