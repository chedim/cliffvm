//! The seat's peer pack (membrane/packs/seat.c1f in the babyseat repository) loads on top of the packs it imports and exports what the peers read. The packs come from `SEAT_PACKS`, the folder `membrane/packs`; no folder, no test.
mod common;
use cliffvm::host::{Host, Options};

#[test]
fn the_seat_pack_loads_and_exports_the_classes_peers_read() {
    let Ok(dir) = std::env::var("SEAT_PACKS") else { return };
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("seatpack-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    let lists: String = ["graph", "seat"].iter().map(|l| std::fs::read_to_string(format!("{dir}/../apps/{l}.packs")).unwrap()).collect();
    let names: Vec<&str> = lists.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).chain(["seat"]).collect();
    let mut last = vec![];
    for _ in 0..4 {   // a pack whose import comes later in the list waits for it, as the loader does
        last = names.iter().filter_map(|name| h.load_pack(name, &std::fs::read_to_string(format!("{dir}/{name}.c1f")).unwrap()).err().filter(|e| !e.contains("isn't loaded") && !e.contains("isn't active")).map(|e| format!("{name}: {e}"))).collect();
    }
    assert!(last.is_empty(), "{last:?}");
    h.rebuild();
    for c in ["LlmRequest", "LlmMsg", "LlmTool", "Chat", "Setting", "Boot", "File", "Dir", "SqlSource", "SqlQuery", "Cron"] {
        h.born(&format!("membrane::{c}:x"), c, Default::default(), "person");
    }
    h.born("Request:r", "Request", Default::default(), "person");
    h.pump();
    let ids = h.exported_ids();
    assert!(ids.contains(&"membrane::Chat:x".to_string()) && ids.contains(&"membrane::LlmRequest:x".to_string()), "{ids:?}");
    assert!(!ids.iter().any(|i| i.starts_with("Request:")), "a class the pack does not export stays the seat's: {ids:?}");
}
