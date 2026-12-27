//! A pack's getters and setters are EXPOSED as read-only entities (#1143): `Getter:<Class>:<prop>`, `Setter:<Class>:<prop>:<name>`. Views over the engine's tables:
//! nothing is stored or journalled, a write is refused, and a pack that leaves takes them with it.
mod common;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn tmpfile() -> String { std::env::temp_dir().join(format!("mem-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string() }

const MEM: &str = "PACK mem 1
Note.shown getter: this.eid
Person.shown getter: this.eid
X.sum getter: (this.a or 0) + (this.b or 0) + len(instances('Note'))
X.kind getter: 'person' if this.who is Person else 'other'
X.peek lazy getter: this.a
X.go on-setter m:
  ALWAYS:
    this.done = this.a
    Note:made = Note(n: this.a)
";
const VIEW: &str = "PACK view 1
V.reads getter: ${'Getter:X:sum'}.reads
V.classes getter: ${'Getter:X:sum'}.classes
V.kind_classes getter: ${'Getter:X:kind'}.classes
V.lazy getter: ${'Getter:X:peek'}.lazy
V.eager getter: ${'Getter:X:sum'}.lazy
V.expr getter: ${'Getter:X:peek'}.expr
V.pack getter: ${'Getter:X:sum'}.pack
V.writes getter: ${'Setter:X:go:m'}.writes
V.creates getter: ${'Setter:X:go:m'}.creates
V.trigger getter: ${'Setter:X:go:m'}.prop
V.getters getter: [g.eid for g in instances('Getter') if startswith(g.eid, 'Getter:X:')]
V.layers getter: ${'Getter:X:sum'}.layers
V.setters getter: [s.eid for s in instances('Setter') if startswith(s.eid, 'Setter:X:')]
V.missing getter: ${'Getter:X:nope'}.reads
";

fn open() -> Host {
    let mut o = Options::new(Some(tmpfile())); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("mem", MEM).unwrap();
    h.load_pack("view", VIEW).unwrap();
    h.rebuild();
    h.born("V:v", "V", props(json!({})), "person");
    h.pump();
    h
}

#[test]
fn a_definition_is_read_as_an_entity() {
    let h = open();
    assert_eq!(h.get("V:v", "reads"), json!(["a", "b"]), "the props the getter reads");
    assert_eq!(h.get("V:v", "classes"), json!(["Note"]), "instances('Note') names a class");
    assert_eq!(h.get("V:v", "kind_classes"), json!(["Person"]), "`is Person` names a class");
    assert_eq!(h.get("V:v", "lazy"), json!(true));
    assert_eq!(h.get("V:v", "eager"), json!(false));
    assert_eq!(h.get("V:v", "expr"), json!("this.a"));
    assert_eq!(h.get("V:v", "pack"), json!("mem"));
    assert_eq!(h.get("V:v", "writes"), json!(["done"]), "a creation is not a property write");
    assert_eq!(h.get("V:v", "creates"), json!(["Note"]));
    assert_eq!(h.get("V:v", "trigger"), json!("go"));
}

#[test]
fn instances_lists_them_and_an_unknown_id_is_absent() {
    let h = open();
    assert_eq!(h.get("V:v", "getters"), json!(["Getter:X:kind", "Getter:X:peek", "Getter:X:sum"]));
    assert_eq!(h.get("V:v", "setters"), json!(["Setter:X:go:m"]));
    assert!(h.get("V:v", "missing").is_null(), "no definition: a null");
    assert!(!h.snapshot().keys().any(|k| k.starts_with("Getter:") || k.starts_with("Setter:")), "nothing is stored as an entity");
}

#[test]
fn a_write_is_refused_and_not_journalled() {
    let h = open();
    let before = h.journal().len();
    h.write("Getter:X:sum", "reads", json!(["z"]), "person");
    h.pump();
    assert_eq!(h.get("V:v", "reads"), json!(["a", "b"]));
    assert_eq!(h.journal().len(), before, "an outside write to a definition is dropped, not journalled");
    assert!(!h.snapshot().contains_key("Getter:X:sum"));
}

#[test]
fn unloading_the_pack_takes_them_away() {
    let h = open();
    h.write("Pack:mem", "text", json!(""), "person");
    h.pump();
    assert!(h.get("V:v", "reads").is_null(), "the getter that read it follows the pack");
    assert_eq!(h.get("V:v", "setters"), json!([]));
    assert_eq!(h.get("V:v", "getters"), json!([]));
}

#[test]
fn a_getter_of_two_layers_shows_the_composed_definition() {
    let h = open();
    assert_eq!(h.get("V:v", "layers"), json!(["mem"]));
    h.load_pack("top", "PACK top 1\nIMPORT mem 1\nX.sum getter WHEN this.a > 5: this.top_a\n").unwrap();
    h.pump();
    assert_eq!(h.get("V:v", "layers"), json!(["top", "mem"]), "top layer first");
    assert_eq!(h.get("V:v", "reads"), json!(["a", "b", "top_a"]), "the composed expression is what the entity reads");
    assert_eq!(h.get("V:v", "pack"), json!("top"));
}

const DOCS: &str = "PACK docs 1
-- How many things.
-- Counts them twice.
D.n getter: 1
-- detached by a blank line

D.m getter: 2
D.k getter: 3
-- Runs when go is written.
D.go on-setter s:
  ALWAYS:
    this.done = 1
";
const DOCVIEW: &str = "PACK dview 1
V.dn getter: ${'Getter:D:n'}.doc
V.dm getter: ${'Getter:D:m'}.doc
V.dk getter: ${'Getter:D:k'}.doc
V.ds getter: ${'Setter:D:go:s'}.doc
";

#[test]
fn a_definition_carries_the_comment_directly_above_it() {
    let mut o = Options::new(Some(tmpfile())); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("docs", DOCS).unwrap();
    h.load_pack("dview", DOCVIEW).unwrap();
    h.rebuild();
    h.born("V:v", "V", props(json!({})), "person");
    h.pump();
    assert_eq!(h.get("V:v", "dn"), json!("How many things.\nCounts them twice."));
    assert_eq!(h.get("V:v", "dm"), json!(""), "a comment a blank line away is not attached");
    assert_eq!(h.get("V:v", "dk"), json!(""), "no comment: empty");
    assert_eq!(h.get("V:v", "ds"), json!("Runs when go is written."));
}
