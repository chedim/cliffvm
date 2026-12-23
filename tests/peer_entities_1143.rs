//! A peer is an entity (membrane docs/graph-link.md, section 18, "a peer is an entity"): the seat's peer driver makes its list agree with the `Peer:<name>` entities every turn. An entity with an
//! `entry` (one item of the fact `peers`) makes the peer, a changed `entry` replaces it, a retired entity stops it, an entry the seat cannot make is `refused` on the entity. The peers of the
//! fact are not entities and no turn touches them. The test plays no peer program: it asks what the driver holds (`Peers::names`) and what the entity says.
#![cfg(all(unix, feature = "store"))]
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::peers::Peers;
use serde_json::{json, Map, Value as J};

fn name(tag: &str) -> String { format!("pe{}{}{}", std::process::id() % 10000, tag, common::unique().rsplit('-').next().unwrap()) }
fn entry(n: &str, ring: u64) -> J { json!({"name": n, "ring_bytes": ring, "slots": 8, "key_cap": 128, "val_cap": 256, "spins": 1000, "depth": 8}) }
fn props(entry: J) -> Map<String, J> { let mut m = Map::new(); m.insert("entry".into(), entry); m }
fn now() -> f64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() }
fn seat(fact: J) -> (Host, Peers) {
    let mut o = Options::new(None); o.effects = false;
    (Host::open(o).unwrap(), Peers::from_fact("membrane", &fact, None, None, now()).unwrap())
}
fn cleanup(names: &[&str]) { for n in names { for part in ["ctl", "sc"] { let _ = graphlink_shm::remove_region(&format!("/gl-{n}-{part}")); } } }

#[test]
fn an_entity_with_an_entry_makes_the_peer_and_a_retired_entity_stops_it() {
    let n = name("a");
    let (h, mut peers) = seat(json!([]));
    peers.pump(&h);
    assert!(peers.names().is_empty());
    h.born(&format!("Peer:{n}"), "Peer", props(entry(&n, 65536)), "t");
    peers.pump(&h);
    assert_eq!(peers.names(), vec![n.clone()], "the entity made the peer");
    assert_eq!(h.get(&format!("Peer:{n}"), "refused"), J::Null);
    h.write(&format!("Peer:{n}"), "", J::Null, "t");   // retire
    peers.pump(&h);
    assert!(peers.names().is_empty(), "the retired entity stopped it");
    cleanup(&[&n]);
}

#[test]
fn a_changed_entry_replaces_the_peer_and_the_same_entry_is_left_alone() {
    let n = name("b");
    let (h, mut peers) = seat(json!([]));
    h.born(&format!("Peer:{n}"), "Peer", props(entry(&n, 65536)), "t");
    peers.pump(&h);
    let first = peers.generation(&n).unwrap();
    peers.pump(&h);
    assert_eq!(peers.generation(&n), Some(first), "the same entry makes no new peer");
    h.write(&format!("Peer:{n}"), "entry", entry(&n, 131072), "t");
    peers.pump(&h);
    assert_eq!(peers.names(), vec![n.clone()]);
    assert_ne!(peers.generation(&n), Some(first), "a changed entry is a new peer in its place");
    cleanup(&[&n]);
}

#[test]
fn an_entry_the_seat_cannot_make_is_refused_on_the_entity_and_makes_no_peer() {
    let n = name("c");
    let (h, mut peers) = seat(json!([]));
    let mut bad = entry(&n, 65536);
    bad.as_object_mut().unwrap().remove("slots");
    h.born(&format!("Peer:{n}"), "Peer", props(bad), "t");
    peers.pump(&h);
    assert!(peers.names().is_empty());
    let why = h.get(&format!("Peer:{n}"), "refused");
    assert!(why.as_str().unwrap_or("").contains("slots"), "the reason names what is missing: {why}");
    peers.pump(&h);
    assert!(peers.names().is_empty(), "a refused entry is not tried again every turn");
    // the entry is mended: the peer is made
    h.write(&format!("Peer:{n}"), "entry", entry(&n, 65536), "t");
    peers.pump(&h);
    assert_eq!(peers.names(), vec![n.clone()]);
    cleanup(&[&n]);
}

#[test]
fn an_entry_whose_name_is_not_the_entitys_is_refused_and_a_peer_of_the_fact_is_never_touched() {
    let (f, e) = (name("d"), name("e"));
    let (h, mut peers) = seat(json!([entry(&f, 65536)]));
    h.born(&format!("Peer:{e}"), "Peer", props(entry(&f, 65536)), "t");   // the entity is named e, the entry f (which the fact holds)
    peers.pump(&h);
    assert_eq!(peers.names(), vec![f.clone()], "the peer of the fact is still the one peer");
    assert!(h.get(&format!("Peer:{e}"), "refused").as_str().is_some());
    h.write(&format!("Peer:{e}"), "", J::Null, "t");
    peers.pump(&h);
    assert_eq!(peers.names(), vec![f.clone()], "retiring the entity does not stop a peer of the fact");
    cleanup(&[&f, &e]);
}

#[test]
fn a_program_next_to_the_seat_is_found_by_its_bare_name() {
    // the seat's own folder (here the test program's) is first on the PATH of the programs the supervisor starts
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let tag = name("f");
    let (prog, mark) = (format!("glpeer-{tag}"), std::env::temp_dir().join(format!("glmark-{tag}")));
    let script = dir.join(&prog);
    std::fs::write(&script, format!("#!/bin/sh\necho started > {}\nsleep 30\n", mark.display())).unwrap();
    { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap(); }
    let n = name("g");
    let mut e = entry(&n, 65536);
    e["run"] = json!({"argv": [prog], "restart_wait_s": 1, "max_restarts": 0, "reset_after_s": 1});
    let (h, mut peers) = seat(json!([]));
    h.born(&format!("Peer:{n}"), "Peer", props(e), "t");
    peers.pump(&h);
    for _ in 0..100 { if mark.exists() { break; } std::thread::sleep(std::time::Duration::from_millis(50)); }
    assert!(mark.exists(), "the program named by its bare name was started from the seat's folder");
    h.write(&format!("Peer:{n}"), "", J::Null, "t");
    peers.pump(&h);
    let _ = std::fs::remove_file(&script); let _ = std::fs::remove_file(&mark);
    cleanup(&[&n]);
}
