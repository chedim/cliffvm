//! The peer pump must not cost subscriptions x entities (#1143, operator 2026-12-16, a seat's profile: after the port-store fix the pump still spent most of its time in `wanted_props`, which scanned every
//! subscription for each entity and for each published cell). A peer that names a few thousand nodes gets the seat's steady turns in the time of reading them, not of comparing each with every subscription.
#![cfg(all(unix, feature = "store"))]
mod common;

use cliffvm::host::{Host, Options};
use cliffvm::peers::Peers;
use graphlink_core::frame::{Op, Target, VERSION};
use graphlink_core::link::{Event, Link, Me};
use graphlink_core::transport::Transport;
use graphlink_shm::cells::{CellState, Cells, CellsReader, Reclaim};
use graphlink_shm::Shm;
use serde_json::{json, Map, Value as J};

const SPINS: u64 = 1000;
const DEPTH: usize = 8;

fn key(eid: &str, prop: &str) -> String { format!("{eid}\u{1}{prop}") }
fn props(v: i64) -> Map<String, J> { let mut m = Map::new(); m.insert("v".into(), json!(v)); m }

struct World { h: Host, peers: Peers, ctl: Shm, link: Link, sc: CellsReader, mine: Cells, rec: Reclaim, name: String }

impl World {
    fn start(slots: u64) -> World { World::start_with(slots, None) }
    fn start_with(slots: u64, pack: Option<(&str, &str)>) -> World { World::boot(slots, pack, None) }
    /// `door`: with a door secret the peer's entry says its namespace (and its `grants`, when given), and the peer's hello carries the token the seat minted for it
    fn boot(slots: u64, pack: Option<(&str, &str)>, door: Option<Option<J>>) -> World {
        let name = format!("r{}x{}", std::process::id() % 100000, common::unique().rsplit('-').next().unwrap());
        let mut o = Options::new(None); o.effects = false;
        let h = Host::open(o).unwrap();
        if let Some((n, text)) = pack { h.load_pack(n, text).unwrap(); }
        let mut entry = json!({"name": name, "ring_bytes": 65536, "slots": slots, "key_cap": 128, "val_cap": 256, "spins": SPINS, "depth": DEPTH});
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
        let mine = Cells::create(format!("/gl-{name}-pc"), 8, 128, 256, 1).unwrap();   // the peer's own table: the seat reads it, and the peer's acknowledgements go in it
        let sc = CellsReader::attach(format!("/gl-{name}-sc")).unwrap();
        let mut link = Link::new(Me { ns: "tester".into(), build: "t".into(), epoch: 1.0, support: vec![VERSION], initiator: false });
        if let Some(d) = &dir { link = link.with_token(std::fs::read_to_string(d.join(format!("{name}.token"))).unwrap().trim().to_string()); let _ = std::fs::remove_dir_all(d); }
        let mut w = World { h, peers, ctl, link, sc, mine, rec: Reclaim::new(), name };
        // the handshake: the seat's hello, ours, then the subscription to the prefix
        for _ in 0..50 { w.turn(); if w.link.is_open() { break; } }
        assert!(w.link.is_open(), "the link never opened");
        let f = w.link.send(vec![Op::Sub { target: Target::Prefix("membrane::Req:".into()), props: None, limit: None }]).unwrap();
        w.ctl.send(&f).unwrap();
        w.turn();
        w
    }
    /// one turn of the seat and of the peer's link
    fn turn(&mut self) {
        self.peers.pump(&self.h);
        let mut sent_hello = false;
        while let Ok(Some(f)) = self.ctl.recv() {
            let (events, reply) = self.link.receive(f);
            if let Some(r) = reply { self.ctl.send(&r).unwrap(); }
            if events.iter().any(|e| matches!(e, Event::Opened { .. })) { sent_hello = true; }
        }
        if sent_hello { let f = self.link.open(); self.ctl.send(&f).unwrap(); }
    }
    fn turns(&mut self, n: usize) { for _ in 0..n { self.turn(); } }
    /// the peer reads the seat's table and says what it has seen
    fn peer_reads(&mut self) -> Vec<(String, CellState)> {
        let seen = Reclaim::before(&self.sc);
        let rows = self.sc.scan("", SPINS, DEPTH).unwrap();
        self.rec.after(seen, &self.sc, &mut self.mine, SPINS, DEPTH).unwrap();
        rows.into_iter().map(|(k, c)| (k, c.state)).collect()
    }
    fn state(&self, eid: &str) -> Option<CellState> { self.sc.get(&key(eid, ""), SPINS, DEPTH).ok().flatten().map(|c| c.state) }
    fn wait(&mut self, what: &str, ok: impl Fn(&World) -> bool) { for _ in 0..200 { self.turn(); if ok(self) { return; } } panic!("{what}"); }
}
impl Drop for World { fn drop(&mut self) { for part in ["ctl", "sc", "pc"] { let _ = graphlink_shm::remove_region(&format!("/gl-{}-{part}", self.name)); } } }


#[test]
fn a_steady_turn_with_thousands_of_node_subscriptions_does_not_compare_every_node_with_every_subscription() {
    const N: usize = 3000;
    let mut w = World::start((N * 4 + 64) as u64);
    for i in 0..N { w.h.born(&format!("membrane::Item:{i}"), "Item", props(i as i64), "t"); }
    for chunk in (0..N).collect::<Vec<_>>().chunks(100) {
        let ops: Vec<Op> = chunk.iter().map(|i| Op::Sub { target: Target::Id(format!("membrane::Item:{i}")), props: Some(vec!["v".into()]), limit: None }).collect();
        let f = w.link.send(ops).unwrap();
        w.ctl.send(&f).unwrap();
        w.turn();
    }
    w.wait("every node never became a cell", |w| w.state(&format!("membrane::Item:{}", N - 1)) == Some(CellState::Live));
    w.turns(3);
    let t = std::time::Instant::now();
    w.turns(10);
    let ms = t.elapsed().as_millis();
    assert!(ms < 1500, "10 steady turns with {N} node subscriptions took {ms} ms: each node and each cell was compared with every subscription");
}
