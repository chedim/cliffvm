//! E1 (docs/field-as-derivation.md, "Storage"): under `field_derivation` a model-written `Pack:<name>.text` is mirrored to a FILE (`<store dir>/packs/<name>.c1f`), and a fresh host on the same store
//! loads those files at boot (`load_pack_dir`); the store's Pack rows are not read under derivation, the FILES are the seat's program.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cliffvm-packfile-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn open(store: &str) -> Host { let mut o = Options::new(Some(store.to_string())); o.effects = false; o.derivation = true; Host::open(o).unwrap() }
fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

#[test]
fn a_model_pack_is_mirrored_to_a_file_and_reloaded_at_boot() {
    let dir = tmp("mirror");
    let store = dir.join("seat.sqlite").to_string_lossy().to_string();
    let pack = "PACK mem 1\nNote:hi.text getter: 'hello'\n";
    {
        let h = open(&store);
        h.born("Pack:mem", "Pack", props(json!({})), "person");
        h.write("Pack:mem", "text", json!(pack), "person");
    }
    let file = dir.join("packs/mem.c1f");
    assert!(file.is_file(), "the write mirrored the pack to its file: {}", file.display());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), pack, "the file holds the text verbatim");

    // a FRESH host on the same store: nothing loaded it yet, then `load_pack_dir` (the boot step under derivation) does
    let h = open(&store);
    assert!(!h.engine().lock().unwrap().1.has_pack("mem"), "nothing loads the model's pack until boot does");
    let names = h.load_pack_dir();
    assert!(names.contains(&"mem".to_string()), "the boot names it: {names:?}");
    assert!(h.engine().lock().unwrap().1.has_pack("mem"), "the model pack loads from its file at boot");
    assert!(h.rows().contains_key("Pack:mem"), "and its Pack entity is born, so the model can see and manage it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn emptying_a_pack_removes_its_file() {
    let dir = tmp("unload");
    let store = dir.join("seat.sqlite").to_string_lossy().to_string();
    {
        let h = open(&store);
        h.born("Pack:mem", "Pack", props(json!({})), "person");
        h.write("Pack:mem", "text", json!("PACK mem 1\n"), "person");
        assert!(dir.join("packs/mem.c1f").is_file());
        h.write("Pack:mem", "text", json!(""), "person");
    }
    assert!(!dir.join("packs/mem.c1f").exists(), "an emptied pack's file is removed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_text_is_not_mirrored_and_the_entity_keeps_the_text_that_runs() {
    let dir = tmp("refuse");
    let store = dir.join("seat.sqlite").to_string_lossy().to_string();
    let good = "PACK mem 1\nNote:hi.text getter: 'hello'\n";
    let bad = "PACK mem 1\nnot c1f at all\n";
    let h = open(&store);
    h.born("Pack:mem", "Pack", props(json!({})), "person");
    h.write("Pack:mem", "text", json!(good), "person");
    assert_eq!(std::fs::read_to_string(dir.join("packs/mem.c1f")).unwrap(), good);
    assert!(h.engine().lock().unwrap().1.has_pack("mem"));
    // a text that does not load: the file and the entity's text must both stay the text that runs
    h.write("Pack:mem", "text", json!(bad), "person");
    assert_eq!(std::fs::read_to_string(dir.join("packs/mem.c1f")).unwrap(), good, "the file keeps the text that runs");
    assert_eq!(h.get("Pack:mem", "text"), json!(good), "the entity's text is the text that runs, not the refused one");
    assert!(h.engine().lock().unwrap().1.has_pack("mem"), "the old pack still runs");
    let _ = std::fs::remove_dir_all(&dir);
}
