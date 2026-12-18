//! A PEER PACK (docs/c1f-layers.md "A peer pack"; docs/graph-link.md section 20; operator 2026-12-18): `NS <namespace>` names the namespace the peer owns, and `EXPORT <Class>` makes the
//! entities of that class visible to the peers that import the pack. The engine says which entities those are; the link reads no class names.
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::syntax::parse_full;
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn host(pack: &str) -> Host {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("peerpack-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("pp", pack).unwrap();
    h.rebuild();
    h
}
const PACK: &str = "PACK pp 1\nNS os\nEXPORT Process\nProcess.shown getter: this.eid\nNote.shown getter: this.eid\n";

#[test]
fn ns_and_export_are_header_lines() {
    let p = parse_full(PACK).unwrap();
    assert_eq!((p.ns.as_deref(), p.exports.clone()), (Some("os"), vec!["Process".to_string()]));
    let e = parse_full("PACK p 1\nNS os\nNS fs\nThing.a getter: 1\n").unwrap_err();
    assert!(e.contains("NS") && e.contains("once"), "{e}");
    let e = parse_full("PACK p 1\nNS\n").unwrap_err();
    assert!(e.contains("NS needs a namespace"), "{e}");
    let e = parse_full("PACK p 1\nNS o:s\n").unwrap_err();
    assert!(e.contains("NS"), "a namespace is letters, digits and underscores: {e}");
}

#[test]
fn an_export_names_a_class_the_pack_defines() {
    let e = parse_full("PACK p 1\nEXPORT Thing\nOther.a getter: 1\n").unwrap_err();
    assert!(e.contains("EXPORT Thing") && e.contains("declares nothing"), "{e}");
    let e = parse_full("PACK p 1\nEXPORT\n").unwrap_err();
    assert!(e.contains("EXPORT needs a class name"), "{e}");
    let e = parse_full("PACK p 1\nEXPORT Thing Other\nThing.a getter: 1\n").unwrap_err();
    assert!(e.contains("one class per line"), "{e}");
}

#[test]
fn an_entity_is_exported_by_its_own_class_and_the_engine_lists_them() {
    let h = host(PACK);
    h.born("Process:a", "Process", props(json!({})), "person");
    h.born("Note:n", "Note", props(json!({})), "person");
    h.born("Thing:t", "Thing", props(json!({"parents": ["cls:process"]})), "person");   // a class in `parents` only
    h.pump();
    assert!(h.is_exported("Process:a"));
    assert!(!h.is_exported("Note:n"), "a class the pack defines and does not export is private");
    assert!(!h.is_exported("Thing:t"), "the entity's own class decides, not `parents`");
    assert!(!h.is_exported("Process:missing"));
    assert_eq!(h.exported_ids(), vec!["Process:a".to_string()]);
}

#[test]
fn a_pack_that_is_not_loaded_exports_nothing() {
    let h = host("PACK pp 1\nProcess.shown getter: this.eid\n");
    h.born("Process:a", "Process", props(json!({})), "person");
    h.pump();
    assert!(!h.is_exported("Process:a"), "no EXPORT line, no export");
    assert!(h.exported_ids().is_empty());
}
