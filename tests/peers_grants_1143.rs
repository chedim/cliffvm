//! The seat's driver on a version 2 link: the grants in a peer's hello token reach the write policy, an accepted write creates the entity of a class a pack owns, and a bad `grants` stops the start.
//! The test plays the peer with graphlink-shm and graphlink-core, as any peer program would.
#![cfg(all(unix, feature = "store"))]
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::peers::Peers;
use graphlink_core::frame::{Op, V2};
use graphlink_core::link::{Event, Link, Me};
use graphlink_core::transport::Transport;
use graphlink_shm::Shm;
use serde_json::{json, Value as J};

struct World { h: Host, peers: Peers, ctl: Shm, link: Link, name: String }

fn v2() -> J { json!({"queue_bytes": 65536, "window": 64, "reassembly_bytes": 1 << 20, "stall_s": 60.0}) }

impl World {
    fn start_with(pack: Option<(&str, &str)>) -> World { World::boot(pack, None) }
    /// `door`: with a door secret the peer's entry says its namespace (and its `grants`, when given), and the peer's hello carries the token the seat minted for it
    fn boot(pack: Option<(&str, &str)>, door: Option<Option<J>>) -> World {
        let name = format!("r{}x{}", std::process::id() % 100000, common::unique().rsplit('-').next().unwrap());
        let mut o = Options::new(None); o.effects = false;
        let h = Host::open(o).unwrap();
        if let Some((n, text)) = pack { h.load_pack(n, text).unwrap(); }
        let mut entry = json!({"name": name, "ring_bytes": 65536, "v2": v2()});
        let mut auth = None;
        let mut dir = None;
        if let Some(grants) = &door {
            entry["ns"] = json!("tester");
            if let Some(g) = grants { entry["grants"] = g.clone(); }
            let d = std::env::temp_dir().join(format!("cliffvm-grants-{name}"));
            auth = Some(cliffvm::admin::PeerAuth { secret: vec![7u8; 32], dir: d.clone(), ttl: 3600.0 });
            dir = Some(d);
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let peers = Peers::from_fact("membrane", &json!([entry]), auth, None, now).unwrap();
        let ctl = Shm::attach(format!("/gl-{name}-ctl")).unwrap();
        let mut link = Link::new(Me { ns: "tester".into(), build: "t".into(), epoch: 1.0, support: vec![V2], initiator: false });
        if let Some(d) = &dir { link = link.with_token(std::fs::read_to_string(d.join(format!("{name}.token"))).unwrap().trim().to_string()); let _ = std::fs::remove_dir_all(d); }
        let mut w = World { h, peers, ctl, link, name };
        for _ in 0..50 { w.turn(); if w.link.is_open() { break; } }
        assert!(w.link.is_open(), "the link never opened");
        w
    }
    /// one turn of the seat and of the peer's link
    fn turn(&mut self) {
        self.h.pump();
        self.peers.pump(&self.h);
        let mut sent_hello = false;
        while let Ok(Some(f)) = self.ctl.recv() {
            let (events, reply) = self.link.receive(f);
            if let Some(r) = reply { self.ctl.send(&r).unwrap(); }
            if events.iter().any(|e| matches!(e, Event::Opened { .. })) { sent_hello = true; }
        }
        if sent_hello { let f = self.link.open(); self.ctl.send(&f).unwrap(); }
        if self.link.is_open() && self.link.ack_due() { if let Ok(f) = self.link.ack_frame() { self.ctl.send(&f).unwrap(); } }
    }
    fn turns(&mut self, n: usize) { for _ in 0..n { self.turn(); } }
    fn wait(&mut self, what: &str, ok: impl Fn(&World) -> bool) { for _ in 0..200 { self.turn(); if ok(self) { return; } } panic!("{what}"); }
}
impl Drop for World { fn drop(&mut self) { let _ = graphlink_shm::remove_region(&format!("/gl-{}-ctl", self.name)); } }

fn peer_writes(w: &mut World, wid: &str, id: &str) {
    let f = w.link.send(vec![Op::Wr { wid: wid.into(), id: id.into(), prop: "v".into(), value: json!(1) }]).unwrap();
    w.ctl.send(&f).unwrap();
}

#[test]
fn an_accepted_write_a_peer_asks_for_creates_the_entity_of_a_class_a_pack_owns() {
    // the driver applied an accepted write as an outside write, and the host drops an outside write to an entity that does not exist when a pack owns its class: the peer got `accepted` and nothing happened.
    // The driver creates the entity (as it makes the `LinkWrite` it asks the verdict of) and then writes.
    let pack = "PACK lk 1\nPROP LinkWrite.id: text\nPROP LinkWrite.peer: text\nPROP LinkWrite.prop: text\nPROP LinkWrite.value: number\nPROP Vm.link: text\nPROP Vm.peer_build: text\nPROP Vm.peer_epoch: number\nPROP Vm.peer_name: text\nLinkWrite.verdict getter: 'accept'\nOwned.kind getter: 'owned'\n";
    let mut w = World::start_with(Some(("lk", pack)));
    let f = w.link.send(vec![Op::Wr { wid: "w1".into(), id: "Owned:made".into(), prop: "v".into(), value: json!(7) }]).unwrap();
    w.ctl.send(&f).unwrap();
    w.wait("the write of a missing entity of an owned class never made it", |w| w.h.get("Owned:made", "v") == json!(7));
    assert_eq!(w.h.get("Owned:made", "kind"), json!("owned"), "the entity is of the class the pack owns");
}

/// a stand-in for the seat's policy (babyseat's packs/link.c1f): accept when one of the grants is a prefix of the id
const GRANT_POLICY: &str = "PACK lk 1\nLinkWrite.verdict getter: 'accept' if len([g for g in this.grants if g == '*' or startswith(this.id, g)]) > 0 else 'refused: no grant'\nLamp.kind getter: 'lamp'\nDoor.kind getter: 'door'\n";

#[test]
fn the_grants_in_a_peers_hello_token_reach_the_write_policy() {
    let mut w = World::boot(Some(("lk", GRANT_POLICY)), Some(Some(json!(["Lamp:"]))));
    peer_writes(&mut w, "w1", "Lamp:a");
    peer_writes(&mut w, "w2", "Door:a");
    w.wait("the granted write never landed", |w| w.h.get("Lamp:a", "v") == json!(1));
    w.turns(10);
    assert!(w.h.get("Door:a", "v").is_null(), "a write outside the granted prefixes is refused");
}

#[test]
fn the_star_grant_means_every_prefix() {
    let mut w = World::boot(Some(("lk", GRANT_POLICY)), Some(Some(json!(["*"]))));
    peer_writes(&mut w, "w1", "Door:a");
    w.wait("a write under `*` never landed", |w| w.h.get("Door:a", "v") == json!(1));
}

#[test]
fn a_peer_with_no_grants_claim_has_an_empty_list() {
    // the policy accepts only when the list is empty (a missing list would be an error, not an empty one)
    let pack = "PACK lk 1\nLinkWrite.verdict getter: 'accept' if len(this.grants) == 0 else 'refused: grants'\nLamp.kind getter: 'lamp'\n";
    let mut w = World::boot(Some(("lk", pack)), Some(None));
    peer_writes(&mut w, "w1", "Lamp:a");
    w.wait("a peer without grants never got an empty list", |w| w.h.get("Lamp:a", "v") == json!(1));
}

#[test]
fn bad_grants_in_the_fact_stop_the_start_and_name_the_peer() {
    for bad in [json!("Lamp:"), json!([""]), json!([1]), json!(["Lamp:", ""])] {
        let entry = json!([{"name": "gbad", "ring_bytes": 65536, "v2": v2(), "ns": "tester", "grants": bad}]);
        let auth = cliffvm::admin::PeerAuth { secret: vec![7u8; 32], dir: std::env::temp_dir().join("cliffvm-grants-gbad"), ttl: 3600.0 };
        let e = Peers::from_fact("membrane", &entry, Some(auth), None, 0.0).err().expect("a bad grants must stop the start");
        assert!(e.contains("grants") && e.contains("gbad"), "{e}");
    }
}
