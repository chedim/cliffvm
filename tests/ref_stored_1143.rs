//! A stored reference is TEXT, `Entity:id.prop` (#1143, operator 2026-12-27): a property declared `ref of <type>` holds one, reads back as a reference, and the store and the journal keep the text.
use cliffvm::host::{Host, Options};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const PACK: &str = "PACK rs 1\nPROP Peer.n: number\nPROP Box.n: number\nPROP Box.name: text\n\
PROP Box.link: ref of number\n\
Box.when getter: time(this.link)\n\
Box.go on-setter mk:\n  this.link = ref(this.n)\n";

fn seat(store: Option<&std::path::Path>, clock: &Arc<AtomicU64>) -> Host {
    let c = clock.clone();
    let mut o = Options::new(store.map(|s| s.to_string_lossy().to_string()));
    o.effects = false;
    o.clock = Box::new(move || f64::from_bits(c.load(Ordering::Relaxed)));
    let h = Host::open(o).unwrap();
    h.load_pack("rs", PACK).unwrap();
    h.load_stored_entities();
    h.rebuild();
    h
}
fn clock() -> Arc<AtomicU64> { Arc::new(AtomicU64::new(100.0f64.to_bits())) }
fn at(c: &Arc<AtomicU64>, t: f64) { c.store(t.to_bits(), Ordering::Relaxed); }
fn born(h: &Host, id: &str, props: J) { h.born(id, id.split(':').next().unwrap(), props.as_object().unwrap().clone(), "person"); h.pump(); }
fn tmp() -> std::path::PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("refstored-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_text_that_names_a_property_is_stored_and_reads_back_as_a_reference() {
    let c = clock(); let h = seat(None, &c);
    born(&h, "Box:a", json!({"n": 1}));
    at(&c, 150.0);
    h.write("Box:a", "n", json!(2), "person");
    h.write("Box:a", "link", json!("Box:a.n"), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "link"), json!("Box:a.n"), "the store holds the text");
    assert_eq!(h.get("Box:a", "when"), json!(150.0), "read back, it is a reference: `time` takes it");
}

#[test]
fn a_setter_stores_a_ref_value_as_its_text() {
    let c = clock(); let h = seat(None, &c);
    born(&h, "Box:a", json!({"n": 1}));
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "link"), json!("Box:a.n"));
    assert_eq!(h.get("Box:a", "when"), json!(100.0));
}

#[test]
fn the_property_is_after_the_last_dot_so_an_id_with_a_dot_or_colons_is_read_right() {
    let c = clock(); let h = seat(None, &c);
    born(&h, "Peer:host.local", json!({"n": 5}));
    born(&h, "Box:a", json!({}));
    h.write("Box:a", "link", json!("Peer:host.local.n"), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "when"), json!(100.0));
    h.write("Box:a", "link", json!("ns::Peer:x.n"), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "link"), json!("ns::Peer:x.n"));
}

#[test]
fn a_text_that_does_not_split_is_refused_with_a_reason() {
    let c = clock(); let h = seat(None, &c);
    born(&h, "Box:a", json!({"n": 1}));
    for (bad, why) in [("Box:a", "no dot"), ("Box:a.", "empty property"), (".n", "no entity"), ("nocolon.n", "not an entity id"), ("Box:a.b:c", "not a property name"), ("Box:1.5", "starts with a digit"), ("Box:a.b c", "not a property name")] {
        h.write("Box:a", "link", json!(bad), "person");
        assert_eq!(h.get("Box:a", "link"), J::Null, "{bad}");
        let r = h.get("Box:a", "refused").to_string();
        assert!(r.contains(why), "{bad}: the reason says `{why}`: {r}");
    }
    h.write("Box:a", "link", json!(7), "person");
    assert_eq!(h.get("Box:a", "link"), J::Null, "a number is not a reference");
}

#[test]
fn the_declared_type_is_checked_against_the_value_the_target_holds_now() {
    let c = clock(); let h = seat(None, &c);
    born(&h, "Box:a", json!({"n": 1, "name": "x"}));
    h.write("Box:a", "link", json!("Box:a.name"), "person");
    assert_eq!(h.get("Box:a", "link"), J::Null, "a text where a number is declared");
    let r = h.get("Box:a", "refused").to_string();
    assert!(r.contains("name") && r.contains("number"), "{r}");
    h.write("Box:a", "link", json!("Box:a.later"), "person");
    assert_eq!(h.get("Box:a", "link"), json!("Box:a.later"), "no value yet: accepted");
    h.write("Box:a", "link", json!("Box:nobody.n"), "person");
    assert_eq!(h.get("Box:a", "link"), json!("Box:nobody.n"), "existence is not required");
}

#[test]
fn a_stored_reference_survives_a_restart_and_a_replay_of_the_journal() {
    let d = tmp(); let store = d.join("s.sqlite");
    let c = clock();
    let live = {
        let h = seat(Some(&store), &c);
        born(&h, "Box:a", json!({"n": 1}));
        at(&c, 150.0);
        h.write("Box:a", "n", json!(2), "person");
        h.write("Box:a", "link", json!("Box:a.n"), "person");
        h.pump();
        assert_eq!(h.get("Box:a", "when"), json!(150.0));
        h.journal()
    };
    let c2 = clock(); at(&c2, 900.0);
    let h = seat(Some(&store), &c2);
    assert_eq!(h.get("Box:a", "link"), json!("Box:a.n"), "the row keeps the text");
    assert_eq!(h.get("Box:a", "when"), json!(150.0), "and it is a reference again");
    let r = seat(None, &c2);
    r.replay(&live);
    r.pump();
    assert_eq!(r.get("Box:a", "link"), json!("Box:a.n"));
    assert_eq!(r.get("Box:a", "when"), json!(150.0), "replay equals live");
    let _ = std::fs::remove_dir_all(d);
}
