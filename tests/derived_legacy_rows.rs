//! Under `field_derivation` the seat loads no stored entities at boot, but LEGACY non-Pack rows remain from before the switch. They are noted as unloaded,
//! so a read of a name the query lists OPENS instead of saying "no such entity" (the seat's own complaint).
use cliffvm::host::{Host, Options};
use serde_json::json;

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cliffvm-legacy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn open(store: &str, derivation: bool) -> Host { let mut o = Options::new(Some(store.to_string())); o.effects = false; o.derivation = derivation; Host::open(o).unwrap() }

#[test]
fn a_legacy_stored_row_is_readable_under_derivation() {
    let dir = tmp("read");
    let store = dir.join("seat.sqlite").to_string_lossy().to_string();
    { let h = open(&store, false); h.born("Note:x", "Note", json!({"text": "legacy"}).as_object().unwrap().clone(), "person"); }
    let h = open(&store, true);
    h.note_stored_unloaded();
    assert_eq!(h.get("Note:x", "text"), json!("legacy"), "a legacy row the query lists opens on read under derivation");
    let _ = std::fs::remove_dir_all(&dir);
}
