//! The seat's side of the peer link, protocol v2 (graphlink docs/events-v2.md, #1143): every peer is spoken to in EVENTS. The seat is the OWNER of what its packs export (a dirty set, one `val` per changed
//! entity, a bounded queue, the ack window, the stalled-reader rule, chunking of a value too big for a frame) and the REPLICA of what the peer exports (`feed_val` from the replica); no cell region exists.
//! A peer that speaks only version 1 is refused and an entry with no `v2` is an error. The test plays the peer with graphlink-core and graphlink-shm, as any peer program would.
#![cfg(all(unix, feature = "store"))]
mod common;

use std::collections::BTreeMap;

use cliffvm::host::{Host, Options};
use cliffvm::peers::Peers;
use graphlink_core::coalesce::{Owner, OwnerLimits, State};
use graphlink_core::frame::{Op, ValBody, V2};
use graphlink_core::link::{Event, Link, Me};
use graphlink_core::replica::{Change, Replica, ReaderLimits};
use graphlink_core::transport::Transport;
use graphlink_shm::Shm;
use serde_json::{json, Map, Value as J};

/// what the seat shows a peer: the classes its pack EXPORTs (no subscription: the peer is given all of them, and every change)
const EXPORTS: &str = "PACK ex 1\nPROP LinkWrite.id: text\nPROP LinkWrite.peer: text\nPROP LinkWrite.prop: text\nPROP Doc.body: text\nPROP Doc.small: number\nPROP LinkWrite.value: number\nPROP Msg.delivered: bool\nPROP Msg.sent_by: text\nPROP Msg.text: text\nPROP Vm.link: text\nPROP Vm.peer_build: text\nPROP Vm.peer_epoch: number\nPROP Vm.peer_name: text\nEXPORT Req\nEXPORT Msg\nEXPORT Doc\nReq.k getter: 1\nMsg.k getter: 1\nDoc.k getter: 1\n";

fn props(v: i64) -> Map<String, J> { let mut m = Map::new(); m.insert("v".into(), json!(v)); m }

/// what the peer owns (the seat follows it): the owner's view of the peer's graph
#[derive(Default)]
struct PeerGraph(BTreeMap<String, (f64, Map<String, J>)>);
impl State for PeerGraph {
    fn entity(&self, eid: &str) -> Option<(f64, Map<String, J>)> { self.0.get(eid).cloned() }
    fn is_exported(&self, eid: &str) -> bool { self.0.contains_key(eid) }
    fn exported_ids(&self) -> Vec<String> { self.0.keys().cloned().collect() }
}

struct Cfg { ring: usize, queue: u64, window: u64, reassembly: u64, stall: f64, support: Vec<u32> }
impl Cfg { fn new() -> Cfg { Cfg { ring: 65536, queue: 65536, window: 64, reassembly: 1 << 20, stall: 60.0, support: vec![V2] } } }

struct World { h: Host, peers: Peers, ctl: Shm, link: Link, name: String, replica: Replica, owner: Option<Owner>, graph: PeerGraph, changes: Vec<Change>, round: u64, joined: bool, got_bye: Option<String>, t0: std::time::Instant, acks: bool, frames_in: u64, sig: Vec<J>, writes: Vec<(String, String, J)>, batches: Vec<Vec<(String, String, J)>>, singles: usize, answer: bool, refuse: Option<String> }

fn entry(name: &str, c: &Cfg) -> J {
    let e = json!({"name": name, "ring_bytes": c.ring, "v2": {"queue_bytes": c.queue, "window": c.window, "reassembly_bytes": c.reassembly, "stall_s": c.stall}});
    e
}
fn fresh_name() -> String { format!("v{}x{}", std::process::id() % 100000, common::unique().rsplit('-').next().unwrap()) }

impl World {
    fn start(c: Cfg) -> World { World::start_with(c, Some(("ex", EXPORTS))) }
    fn start_with(c: Cfg, pack: Option<(&str, &str)>) -> World { World::start_pre(c, pack, 0) }
    /// `pre` exported entities exist before the link does
    fn start_pre(c: Cfg, pack: Option<(&str, &str)>, pre: usize) -> World {
        let name = fresh_name();
        let mut o = Options::new(None); o.effects = false;
        let h = Host::open(o).unwrap();
        if let Some((n, text)) = pack { h.load_pack(n, text).unwrap(); }
        for i in 0..pre { h.born(&format!("membrane::Req:p{i}"), "Req", props(i as i64), "t"); }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let peers = Peers::from_fact("membrane", &json!([entry(&name, &c)]), None, None, now).unwrap();
        let ctl = Shm::attach(format!("/gl-{name}-ctl")).unwrap();
        let link = Link::new(Me { ns: "tester".into(), build: "t".into(), epoch: 1.0, support: c.support.clone(), initiator: false });
        let mut w = World { h, peers, ctl, link, name, replica: Replica::new(ReaderLimits { reassembly_bytes: c.reassembly as usize }), owner: None, graph: PeerGraph::default(), changes: vec![], round: 1, joined: false, got_bye: None, t0: std::time::Instant::now(), acks: true, frames_in: 0, sig: vec![], writes: vec![], batches: vec![], singles: 0, answer: true, refuse: None };
        let limits = OwnerLimits { queue_bytes: c.queue as usize, window: c.window, stall_s: c.stall, frame_limit: w.ctl.frame_limit() };
        w.owner = Some(Owner::new(limits, V2, 0.0));
        for _ in 0..50 { w.turn(); if w.link.is_open() { break; } }
        assert!(w.link.is_open(), "the link never opened");
        w
    }
    /// one turn of the seat and of the peer
    fn turn(&mut self) {
        self.h.pump();
        self.peers.pump(&self.h);
        let mut sent_hello = false;
        let mut received = false;
        while let Ok(Some(f)) = self.ctl.recv() {
            received = true; self.frames_in += 1;
            let (events, reply) = self.link.receive(f);
            if let Some(r) = reply { self.ctl.send(&r).unwrap(); }
            for ev in events {
                match ev {
                    Event::Opened { .. } => sent_hello = true,
                    Event::Op(op @ (Op::Val { .. } | Op::Chunk { .. } | Op::End { .. })) => { let ch = self.replica.apply(&op); self.changes.extend(ch); }
                    Event::Op(Op::Wr { wid, id, prop, value }) => { self.writes.push((id, prop, value)); self.singles += 1; if self.answer { let f = self.link.send(vec![Op::Res { wid, refused: self.refuse.clone() }]).unwrap(); self.ctl.send(&f).unwrap(); } }
                    Event::Op(Op::WrBatch { wid, writes }) => { self.writes.extend(writes.iter().cloned()); self.batches.push(writes); if self.answer { let f = self.link.send(vec![Op::Res { wid, refused: self.refuse.clone() }]).unwrap(); self.ctl.send(&f).unwrap(); } }
                    Event::Op(Op::Signal { seq, eid, cls, prop, value, by }) => self.sig.push(json!({"seq": seq, "eid": eid, "cls": cls, "prop": prop, "value": value, "by": by})),
                    Event::Op(Op::Bye { why }) => self.got_bye = Some(why),
                    Event::Closed { .. } | Event::Failed { .. } => { if self.got_bye.is_none() { self.got_bye = Some("closed".into()); } }
                    _ => {}
                }
            }
        }
        if sent_hello { let f = self.link.open(); self.ctl.send(&f).unwrap(); }
        if !self.link.is_open() { return; }
        let mut sent = 0;
        if self.link.version() >= V2 {
            if let Some(o) = self.owner.as_mut() {
                if !self.joined { o.join(&self.graph); self.joined = true; }
                o.commit(self.round); self.round += 1;
                let now = self.t0.elapsed().as_secs_f64();
                let frames = o.pump(&self.graph, &mut self.link, self.ctl.pending_bytes(), now);
                sent = frames.len();
                for f in frames { self.ctl.send(&f).unwrap(); }
            }
        }
        if received && sent == 0 && self.acks { if let Ok(f) = self.link.ack_frame() { self.ctl.send(&f).unwrap(); } }
    }
    fn turns(&mut self, n: usize) { for _ in 0..n { self.turn(); } }
    fn wait(&mut self, what: &str, ok: impl Fn(&World) -> bool) { for _ in 0..3000 { self.turn(); if ok(self) { return; } } panic!("{what}"); }
    /// the peer subscribes to the seat's SIGNAL channel from `since` (docs/signals.md)
    fn watch_signals(&mut self, since: f64) { let f = self.link.send(vec![Op::Signals { since }]).unwrap(); self.ctl.send(&f).unwrap(); }
    /// the peer acks consuming signals up to `seq`
    fn ack_signals(&mut self, seq: f64) { let f = self.link.send(vec![Op::Ack { seq }]).unwrap(); self.ctl.send(&f).unwrap(); }
    fn peer_changes(&mut self, eid: &str, mut m: Map<String, J>) {
        let r = self.graph.0.get(eid).map_or(1.0, |(r, _)| r + 1.0);
        let mut cur = self.graph.0.get(eid).map(|(_, p)| p.clone()).unwrap_or_default();
        cur.append(&mut m);
        self.graph.0.insert(eid.to_string(), (r, cur));
        self.owner.as_mut().unwrap().changed(eid);
    }
}
impl Drop for World { fn drop(&mut self) { let _ = graphlink_shm::remove_region(&format!("/gl-{}-ctl", self.name)); } }

#[test]
fn a_v2_link_makes_only_the_control_rings() {
    let mut w = World::start(Cfg::new());
    assert_eq!(w.link.version(), V2, "both sides speak 2: the link settles on it");
    w.turns(5);
    assert!(Shm::attach(format!("/gl-{}-sc", w.name)).is_err(), "no seat table");
    assert!(Shm::attach(format!("/gl-{}-pc", w.name)).is_err(), "and no peer table");
}

#[test]
fn what_a_v2_peer_subscribed_to_arrives_as_vals_changes_and_gone() {
    let mut w = World::start(Cfg::new());
    w.h.born("membrane::Req:a", "Req", props(1), "t");
    w.wait("the new entity never reached the peer's replica", |w| w.replica.get("membrane::Req:a").map_or(false, |e| e.props.get("v") == Some(&json!(1))));
    w.h.write("membrane::Req:a", "v", json!(2), "t");
    w.wait("the change never reached the replica", |w| w.replica.get("membrane::Req:a").map_or(false, |e| e.props.get("v") == Some(&json!(2))));
    w.h.write("membrane::Req:a", "", J::Null, "t");   // retire
    w.wait("the retired entity is never told gone", |w| w.replica.get("membrane::Req:a").is_none());
    assert!(w.changes.iter().any(|c| matches!(c, Change::Gone { eid } if eid == "membrane::Req:a")));
}

#[test]
fn the_seat_follows_what_a_v2_peer_owns_through_the_replica() {
    let pack = "PACK lt 1\nLight.title getter: tester::Thing:t.n\n";
    let mut w = World::start_with(Cfg::new(), Some(("lt", pack)));
    w.peer_changes("tester::Thing:t", { let mut m = Map::new(); m.insert("n".into(), json!(5)); m });
    w.h.born("Light:a", "Light", Map::new(), "t");   // its getter reads the peer's node: the seat asks for it
    w.wait("the seat never read the peer's value", |w| w.h.get("Light:a", "title") == json!(5));
    w.peer_changes("tester::Thing:t", { let mut m = Map::new(); m.insert("n".into(), json!(6)); m });
    w.wait("the peer's change never reached the engine", |w| w.h.get("Light:a", "title") == json!(6));
}

#[test]
fn the_seat_acknowledges_what_it_takes_so_a_peers_window_keeps_moving() {
    // the peer may have only 4 frames outstanding; it owns 40 nodes the engine reads (one getter each), so it sends 40 frames and goes on only as the seat's frames carry `ack`
    let mut pack = String::from("PACK lw 1\n");
    for i in 0..40 { pack.push_str(&format!("Light.t{i} getter: tester::Thing:{i}.n\n")); }
    let mut c = Cfg::new(); c.window = 4;
    let mut w = World::start_with(c, Some(("lw", &pack)));
    for i in 0..40 { w.peer_changes(&format!("tester::Thing:{i}"), { let mut m = Map::new(); m.insert("n".into(), json!(i)); m }); }
    w.h.born("Light:a", "Light", Map::new(), "t");
    w.wait("the window never moved: the seat's acknowledgements do not reach the peer", |w| (0..40).all(|i| w.h.get("Light:a", &format!("t{i}")) == json!(i)));
}

#[test]
fn a_peers_last_frame_is_acknowledged_so_an_idle_link_never_stalls() {
    // The seat takes a peer frame, then both sides go quiet: the seat must STILL acknowledge it (its frame's `ack`, by the link's own `ack_due` rule -- not a `received && sent_now == 0` guess).
    // A frame left un-acked and never cleared is what trips a peer's `stall_s` (the reactor dropped `overloaded` after a batch) -- here it must clear with no further traffic.
    let mut w = World::start(Cfg::new());
    let f = w.link.send(vec![Op::Wr { wid: "w1".into(), id: "membrane::X:1".into(), prop: "v".into(), value: json!(1) }]).unwrap();
    w.ctl.send(&f).unwrap();
    w.turns(5);
    assert_eq!(w.link.outstanding(), 0, "the seat acknowledged every NON-EMPTY frame the peer sent: none is left outstanding on an idle link (the `stall_s` rule reads outstanding, not the empty acks)");
}

#[test]
fn entities_born_and_retired_round_after_round_never_meet_a_limit() {
    // far more entities than the old 16-slot table of the same peer could ever hold at once, and each is retired
    let mut w = World::start(Cfg::new());
    for round in 0..40 {
        let ids: Vec<String> = (0..25).map(|i| format!("membrane::Req:r{round}e{i}")).collect();
        for (i, id) in ids.iter().enumerate() { w.h.born(id, "Req", props(i as i64), "t"); }
        w.wait(&format!("round {round}: the new entities never reached the replica"), |w| ids.iter().all(|id| w.replica.get(id).is_some()));
        for id in &ids { w.h.write(id, "", J::Null, "t"); }
        w.wait(&format!("round {round}: the retired entities were never told gone"), |w| ids.iter().all(|id| w.replica.get(id).is_none()));
    }
    assert!(!w.changes.iter().any(|c| matches!(c, Change::Refused { .. })), "nothing was refused");
    assert_eq!(w.replica.len(), 0, "the replica holds nothing of what was retired");
}

#[test]
fn ten_thousand_long_lived_entities_arrive_whole_and_keep_changing() {
    let mut c = Cfg::new(); c.ring = 1 << 20; c.window = 256; c.queue = 1 << 20;
    let mut w = World::start(c);
    for i in 0..10_000 { let mut m = Map::new(); m.insert("text".into(), json!(format!("message {i}"))); m.insert("sent_by".into(), json!("p")); m.insert("delivered".into(), json!(false)); w.h.born(&format!("membrane::Msg:{i:05}"), "Msg", m, "t"); }
    w.wait("the ten thousand never all reached the replica", |w| w.replica.len() == 10_000);
    assert_eq!(w.replica.get("membrane::Msg:09999").unwrap().props.get("text"), Some(&json!("message 9999")));
    for i in (0..10_000).step_by(1000) { w.h.write(&format!("membrane::Msg:{i:05}"), "delivered", json!(true), "t"); }
    w.wait("the changes never reached the replica", |w| (0..10_000).step_by(1000).all(|i| w.replica.get(&format!("membrane::Msg:{i:05}")).map_or(false, |e| e.props.get("delivered") == Some(&json!(true)))));
    assert!(!w.changes.iter().any(|c| matches!(c, Change::Refused { .. })), "nothing was refused");
}

#[test]
fn a_value_larger_than_the_ring_arrives_whole_in_pieces() {
    let mut c = Cfg::new(); c.ring = 8192;
    let mut w = World::start(c);
    let big = "x".repeat(60_000);
    let mut m = Map::new(); m.insert("body".into(), json!(big.clone())); m.insert("small".into(), json!(1));
    w.h.born("membrane::Doc:a", "Doc", m, "t");
    w.wait("the big value never arrived", |w| w.replica.get("membrane::Doc:a").map_or(false, |e| e.props.get("body") == Some(&json!(big.clone()))));
    assert_eq!(w.replica.get("membrane::Doc:a").unwrap().props.get("small"), Some(&json!(1)));
}

#[test]
fn a_reader_that_never_acknowledges_is_dropped_as_overloaded() {
    let mut c = Cfg::new(); c.window = 4; c.stall = 0.3;
    let mut w = World::start(c);
    w.turns(3);
    w.acks = false;   // the peer reads and says nothing: its frames carry no ack
    for i in 0..200 { w.h.born(&format!("membrane::Req:s{i}"), "Req", props(i), "t"); }
    w.turns(20);
    assert!(w.got_bye.is_none(), "not yet: the stall time has not passed");
    std::thread::sleep(std::time::Duration::from_millis(450));
    w.wait("the stalled reader was never dropped", |w| w.got_bye.is_some());
    assert_eq!(w.got_bye.as_deref(), Some("overloaded"));
    assert_eq!(w.h.get("Vm:tester", "link"), json!("gone"), "the peer is shown gone");
}

#[test]
fn a_peer_that_speaks_only_version_1_is_refused() {
    let name = fresh_name();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    let c = Cfg::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let mut peers = Peers::from_fact("membrane", &json!([entry(&name, &c)]), None, None, now).unwrap();
    let mut ctl = Shm::attach(format!("/gl-{name}-ctl")).unwrap();
    let mut link = Link::new(Me { ns: "tester".into(), build: "t".into(), epoch: 1.0, support: vec![1], initiator: false });
    let mut bye = None;
    for _ in 0..30 {
        peers.pump(&h);
        let mut hello = false;
        while let Ok(Some(f)) = ctl.recv() {
            let (events, reply) = link.receive(f);
            if let Some(r) = reply { ctl.send(&r).unwrap(); }
            for e in events { match e { Event::Opened { .. } => hello = true, Event::Op(Op::Bye { why }) => bye = Some(why), _ => {} } }
        }
        if hello { let f = link.open(); ctl.send(&f).unwrap(); }
    }
    assert!(!link.is_open(), "the seat speaks version 2 only: a peer that speaks 1 never gets a link ({bye:?})");
    assert_ne!(h.get("Vm:tester", "link"), json!("up"), "and the peer is not shown as up");
    let _ = graphlink_shm::remove_region(&format!("/gl-{name}-ctl"));
}

#[test]
fn an_entry_without_v2_is_an_error_that_names_it() {
    let e = Peers::from_fact("membrane", &json!([{"name": "nov2", "ring_bytes": 65536}]), None, None, 0.0).err().expect("no v2, no peer");
    assert!(e.contains("v2") && e.contains("nov2"), "{e}");
}

#[test]
fn the_numbers_of_a_v2_declaration_are_the_owners_and_a_bad_one_is_named() {
    let now = 0.0;
    let ok = |e: J| Peers::from_fact("membrane", &json!([e]), None, None, now);
    let base = |v2: J| json!({"name": fresh_name(), "ring_bytes": 65536, "v2": v2});
    for (missing, v2) in [
        ("queue_bytes", json!({"window": 64, "reassembly_bytes": 1024, "stall_s": 60})),
        ("window", json!({"queue_bytes": 1024, "reassembly_bytes": 1024, "stall_s": 60})),
        ("reassembly_bytes", json!({"queue_bytes": 1024, "window": 64, "stall_s": 60})),
        ("stall_s", json!({"queue_bytes": 1024, "window": 64, "reassembly_bytes": 1024})),
    ] {
        let e = ok(base(v2)).err().unwrap_or_else(|| panic!("{missing} missing was accepted"));
        assert!(e.contains(missing) && e.contains("peers") && e.contains("no default"), "{e}");
    }
    let e = ok(base(json!({"queue_bytes": 0, "window": 64, "reassembly_bytes": 1024, "stall_s": 60}))).err().expect("zero is no number");
    assert!(e.contains("queue_bytes"), "{e}");
    let e = ok(base(json!({"queue_bytes": 1024, "window": 64, "reassembly_bytes": 1024, "stall_s": -1}))).err().expect("a negative time");
    assert!(e.contains("stall_s"), "{e}");
    let e = ok(base(json!("yes"))).err().expect("v2 is an object");
    assert!(e.contains("v2"), "{e}");
    let _ = ValBody::Gone;
}

#[test]
fn the_seat_pushes_signals_to_a_subscribed_peer_and_resends_un_acked_ones() {
    // Box.d is an uncovered getter (nothing reads it): its value changes ARE signals (docs/signals.md)
    let pack = "PACK sg 1\nBox.d getter: this.v\n";
    let mut w = World::start_with(Cfg::new(), Some(("sg", pack)));
    w.watch_signals(0.0);
    w.turns(3);
    w.h.born("Box:1", "Box", Map::new(), "link:react");
    w.h.write("Box:1", "v", json!(7), "link:react");
    w.wait("no signal with the new value reached the subscribed peer", |w| w.sig.iter().any(|s| s["eid"] == json!("Box:1") && s["prop"] == json!("d") && s["value"] == json!(7)));
    let s = w.sig.iter().find(|s| s["prop"] == json!("d") && s["value"] == json!(7)).cloned().unwrap();
    assert_eq!(s["cls"], json!("Box"));
    assert_eq!(s["by"], json!("link:react"), "the signal carries its cause (the round-origin writer): {s}");
    // the peer never acked: watching again from 0 (a reconnect would do the same) re-sends them -- at-least-once per subscribed client
    let before = w.sig.len();
    w.watch_signals(0.0);
    w.wait("the un-acked signals were not re-sent", |w| w.sig.len() > before);
    // now it acks: a fresh watch from the acked seq re-sends nothing
    let top = w.sig.iter().filter_map(|s| s["seq"].as_f64()).fold(0.0f64, f64::max);
    w.ack_signals(top);
    w.turns(3);
    let n = w.sig.len();
    w.watch_signals(top);
    w.turns(3);
    assert_eq!(w.sig.len(), n, "once acked, the signals are not sent again");
}

#[test]
fn the_peer_is_shown_what_the_packs_export_and_nothing_else_with_no_subscription() {
    let mut w = World::start(Cfg::new());
    w.h.born("membrane::Req:a", "Req", props(1), "t");
    w.h.born("membrane::Secret:a", "Secret", props(9), "t");   // a class no pack exports
    w.wait("the exported entity never reached the replica", |w| w.replica.get("membrane::Req:a").is_some());
    w.turns(20);
    assert!(w.replica.get("membrane::Secret:a").is_none(), "an entity of a class nobody exports is not shown");
    // a peer that joins later is replayed everything exported (the round 0 `join`)
    w.h.born("membrane::Req:b", "Req", props(2), "t");
    w.wait("a second exported entity never arrived", |w| w.replica.get("membrane::Req:b").is_some());
}

#[test]
fn a_node_the_engine_reads_that_the_peer_does_not_have_is_gone_once_the_peers_state_is_whole() {
    let pack = "PACK la 1\nLight.title getter: str(why(tester::Thing:none.n))\n";
    let mut w = World::start_with(Cfg::new(), Some(("la", pack)));
    w.peer_changes("tester::Thing:t", { let mut m = Map::new(); m.insert("n".into(), json!(5)); m });   // the peer exports something, so its first round ends
    w.h.born("Light:a", "Light", Map::new(), "t");
    w.wait("the read of an entity the peer does not have never ended", |w| w.h.get("Light:a", "title").as_str().map_or(false, |t| t.contains("absent")));
}

/// What the door's `entity_write` does first: it reads the `eid` of the target (`${spec}['eid']`, a bare id may name a twin), and of an entity another graph owns that read is answered by the owner too:
/// the entity's id when it has it, absent when it has not. Nothing waits on it for ever (the live bug of 0.7.0: the write was never made, the door held).
#[test]
fn a_read_of_the_eid_of_a_peers_entity_is_answered_whether_it_exists_or_not() {
    let pack = "PACK ei 1\nLight.has getter: ${'tester::Thing:t'}['eid']\nLight.none getter: ${'tester::Thing:none'}['eid']\nLight.none_why getter: str(why(${'tester::Thing:none'}['eid']))\n";
    let mut w = World::start_with(Cfg::new(), Some(("ei", pack)));
    w.peer_changes("tester::Thing:t", { let mut m = Map::new(); m.insert("n".into(), json!(5)); m });
    w.h.born("Light:a", "Light", Map::new(), "t");
    w.wait("the eid of an entity the peer has was never answered", |w| w.h.get("Light:a", "has") == json!("tester::Thing:t"));
    w.wait("the eid of an entity the peer has not was never answered", |w| w.h.get("Light:a", "none_why").as_str().map_or(false, |t| t.contains("absent")));
}

#[test]
fn a_write_to_an_entity_the_peer_owns_is_carried_and_the_writers_outbox_returns_to_zero_on_a_v2_link() {
    // a setter writes a prop of an entity that does not exist yet on the peer's side, then a prop of one it has: the peer answers each (`res`), and the writer's `outbox` is back to 0
    let pack = "PACK wr 1\nBox.go on-setter go:\n  WHEN this.go == True:\n    ('tester::Process:x').argv = ['/usr/bin/uname', '-a']\n    ('tester::Process:y').cwd = '/tmp'\n";
    let mut w = World::start_with(Cfg::new(), Some(("wr", pack)));
    w.turns(10);
    w.h.born("Box:a", "Box", Map::new(), "t");
    w.h.write("Box:a", "go", json!(true), "person");
    w.turns(30); eprintln!("outbox={} refused={} writes={:?}", w.h.get("Box:a", "outbox"), w.h.get("Box:a", "refused"), w.writes);
    w.wait("the writes never reached the peer", |w| w.writes.len() == 2);
    assert_eq!(w.writes[0], ("tester::Process:x".to_string(), "argv".to_string(), json!(["/usr/bin/uname", "-a"])));
    w.wait("the writer's outbox never came back to 0: the peer's answer is not taken on a v2 link", |w| w.h.get("Box:a", "outbox") == json!(0));
}

const BATCH3: &str = "PACK wb 1\nBox.go on-setter go:\n  WHEN this.go == True:\n    ('tester::Process:x').argv = ['/usr/bin/uname']\n    ('tester::Process:x').cwd = '/tmp'\n    ('tester::Process:x').env = {'A': '1'}\n";

#[test]
fn the_props_a_setter_run_wrote_to_a_peers_entity_reach_it_as_one_batch_answered_once() {
    let mut w = World::start_with(Cfg::new(), Some(("wb", BATCH3)));
    w.turns(10);
    w.h.born("Box:a", "Box", Map::new(), "t");
    w.h.write("Box:a", "go", json!(true), "person");
    w.wait("the batch never reached the peer", |w| !w.batches.is_empty());
    w.turns(10);
    assert_eq!(w.batches.len(), 1, "ONE frame for the run: {:?}", w.batches);
    assert_eq!(w.singles, 0, "no single `wr` besides it");
    let props: Vec<&str> = w.batches[0].iter().map(|(_, p, _)| p.as_str()).collect();
    assert_eq!(props, ["argv", "cwd", "env"], "in the order they were written");
    assert!(w.batches[0].iter().all(|(id, ..)| id == "tester::Process:x"));
    w.wait("the writer's outbox never came back to 0 after the one `res`", |w| w.h.get("Box:a", "outbox") == json!(0));
}

#[test]
fn a_refused_batch_refuses_the_writer_once_with_the_peers_reason() {
    let mut w = World::start_with(Cfg::new(), Some(("wb", BATCH3)));
    w.refuse = Some("refused: argv is not an executable".into());
    w.turns(10);
    w.h.born("Box:a", "Box", Map::new(), "t");
    w.h.write("Box:a", "go", json!(true), "person");
    w.wait("the refusal never reached the writer", |w| w.h.get("Box:a", "refused").to_string().contains("argv is not an executable"));
    w.turns(10);
    assert_eq!(w.batches.len(), 1);
    let shown = w.h.get("Box:a", "refused").to_string();
    assert_eq!(shown.matches("argv is not an executable").count(), 1, "the reason once, not once per write: {shown}");
}

#[test]
fn a_run_with_one_write_is_a_plain_wr_and_two_writers_are_two_batches() {
    let pack = "PACK wc 1\nBox.go on-setter go:\n  WHEN this.go == True:\n    ('tester::Process:x').argv = ['/usr/bin/uname']\nBox.go2 on-setter go2:\n  WHEN this.go2 == True:\n    ('tester::Process:y').argv = ['a']\n    ('tester::Process:y').cwd = '/tmp'\n";
    let mut w = World::start_with(Cfg::new(), Some(("wc", pack)));
    w.turns(10);
    w.h.born("Box:a", "Box", Map::new(), "t");
    w.h.born("Box:b", "Box", Map::new(), "t");
    w.h.write("Box:a", "go", json!(true), "person");
    w.h.write("Box:b", "go2", json!(true), "person");
    w.wait("the writes never reached the peer", |w| w.writes.len() == 3);
    w.turns(10);
    assert_eq!(w.singles, 1, "the run with one write is a `wr`");
    assert_eq!(w.batches.len(), 1, "the run with two is a batch: {:?}", w.batches);
    assert_eq!(w.batches[0].len(), 2);
}

/// The real `graphlink-os` program (its path in `GRAPHLINK_OS`; no path, no test) takes a write to a `Process` that does not exist yet, and the writer's `outbox` returns to 0.
#[test]
fn the_os_peer_answers_a_forwarded_write_on_a_v2_link() {
    let Ok(bin) = std::env::var("GRAPHLINK_OS") else { return };
    let name = fresh_name();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("wr", "PACK wr 1\nEXPORT Msg\nMsg.k getter: 1\nBox.go on-setter go:\n  WHEN this.go == True:\n    (this.spec).[this.p] = this.v\n").unwrap();
    let entry = json!({"name": name, "ns": "os", "ring_bytes": 262144, "v2": {"queue_bytes": 1048576, "window": 64, "reassembly_bytes": 4194304, "stall_s": 600},
        "run": {"argv": [bin, "serve", "--peer", name, "--ns", "os", "--slots", "64", "--key-cap", "128", "--val-cap", "4096", "--epoch", "1", "--spins", "1000", "--depth", "8", "--nap-ms", "500",
                         "--max-procs", "8", "--max-jobs", "8", "--out-cap", "1500", "--run-timeout-s", "120", "--die-with-parent", "--queue-bytes", "1048576", "--window", "64", "--stall-s", "600", "--reassembly-bytes", "4194304"],
                "restart_wait_s": 5, "max_restarts": 0, "reset_after_s": 60}});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let mut peers = Peers::from_fact("membrane", &json!([entry]), None, None, now).unwrap();
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < 20 && h.get("Vm:os", "link") != json!("up") { h.pump(); peers.pump(&h); std::thread::sleep(std::time::Duration::from_millis(20)); }
    assert_eq!(h.get("Vm:os", "link"), json!("up"));
    let n: usize = std::env::var("GRAPHLINK_OS_MSGS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    for i in 0..n { let mut m = Map::new(); m.insert("text".into(), json!("x".repeat(500))); h.born(&format!("Msg:{i:06}"), "Msg", m, "t"); }
    h.born("Box:a", "Box", props_of(json!({"spec": "os::Process:x", "p": "argv", "v": ["/usr/bin/uname", "-a"]})), "t");
    h.write("Box:a", "go", json!(true), "person");
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < 30 && h.get("Box:a", "outbox") != json!(0) { h.pump(); peers.pump(&h); std::thread::sleep(std::time::Duration::from_millis(20)); }
    let tt = std::time::Instant::now(); for _ in 0..20 { h.pump(); peers.pump(&h); } eprintln!("per turn: {:?}", tt.elapsed() / 20);
    assert_eq!(h.get("Box:a", "outbox"), json!(0), "refused: {}", h.get("Box:a", "refused"));
    for part in ["ctl", "sc", "pc"] { let _ = graphlink_shm::remove_region(&format!("/gl-{name}-{part}")); }
}

fn props_of(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

/// A getter that reads a property of an entity the real `graphlink-os` owns has its value once the peer's state is in (the first read, not only a later one).
#[test]
fn a_first_read_of_an_os_entity_is_answered_on_a_v2_link() {
    let Ok(bin) = std::env::var("GRAPHLINK_OS") else { return };
    let name = fresh_name();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("rd", "PACK rd 1\nBox.cpus getter: ${'os::Cpu:main'}['ncpu']\nBox.nope getter: ${'os::Process:x'}['argv']\nBox.noprop getter: ${'os::Cpu:main'}['nothing']\n").unwrap();
    let entry = json!({"name": name, "ns": "os", "ring_bytes": 262144, "v2": {"queue_bytes": 1048576, "window": 64, "reassembly_bytes": 4194304, "stall_s": 600},
        "run": {"argv": [bin, "serve", "--peer", name, "--ns", "os", "--slots", "64", "--key-cap", "128", "--val-cap", "4096", "--epoch", "1", "--spins", "1000", "--depth", "8", "--nap-ms", "50",
                         "--max-procs", "8", "--max-jobs", "8", "--out-cap", "1500", "--run-timeout-s", "120", "--die-with-parent", "--queue-bytes", "1048576", "--window", "64", "--stall-s", "600", "--reassembly-bytes", "4194304"],
                "restart_wait_s": 5, "max_restarts": 0, "reset_after_s": 60}});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let mut peers = Peers::from_fact("membrane", &json!([entry]), None, None, now).unwrap();
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < 20 && h.get("Vm:os", "link") != json!("up") { h.pump(); peers.pump(&h); std::thread::sleep(std::time::Duration::from_millis(20)); }
    h.born("Box:a", "Box", Map::new(), "t");
    let t = std::time::Instant::now();
    let done = |h: &Host| h.get("Box:a", "cpus").is_number();
    while t.elapsed().as_secs() < 15 && !done(&h) { h.pump(); peers.pump(&h); std::thread::sleep(std::time::Duration::from_millis(20)); }
    eprintln!("cpus={} nope={} noprop={}", h.get("Box:a", "cpus"), h.get("Box:a", "nope"), h.get("Box:a", "noprop"));
    assert!(done(&h), "the first read of os::Cpu:main.ncpu stayed {}", h.get("Box:a", "cpus"));
    for part in ["ctl", "sc", "pc"] { let _ = graphlink_shm::remove_region(&format!("/gl-{name}-{part}")); }
}

/// The real `graphlink-fs` (path in `GRAPHLINK_FS`): the door's way into a file the peer has not attached: the read of its `eid`, of `exists`, and a write of `content` that makes it.
#[test]
fn the_fs_peer_answers_a_read_and_a_write_of_a_file_it_has_not_attached() {
    let Ok(bin) = std::env::var("GRAPHLINK_FS") else { return };
    let name = fresh_name();
    let root = std::env::temp_dir().join(format!("fsroot-{name}")); std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("here.txt"), "hi").unwrap();
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("fw", "PACK fw 1\nBox.id getter: ${'fs::File:t7.txt'}['eid']\nBox.ex getter: ${'fs::File:here.txt'}['exists']\nBox.exwhy getter: str(why(${'fs::File:here.txt'}['exists']))\nBox.idwhy getter: str(why(${'fs::File:t7.txt'}['eid']))\nBox.go on-setter go:\n  WHEN this.go == True:\n    ('fs::File:t7.txt').content = 'hello'\n").unwrap();
    let entry = json!({"name": name, "ns": "fs", "ring_bytes": 262144, "v2": {"queue_bytes": 1048576, "window": 64, "reassembly_bytes": 1099511627776u64, "stall_s": 600},
        "run": {"argv": [bin, "serve", "--peer", name, "--ns", "fs", "--root", root.to_str().unwrap(), "--slots", "2048", "--key-cap", "128", "--val-cap", "65536", "--epoch", "1", "--spins", "1000", "--depth", "8", "--nap-ms", "50",
                         "--die-with-parent", "--queue-bytes", "1048576", "--window", "64", "--stall-s", "600", "--reassembly-bytes", "1099511627776"], "restart_wait_s": 5, "max_restarts": 0, "reset_after_s": 60}});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let mut peers = Peers::from_fact("membrane", &json!([entry]), None, None, now).unwrap();
    let spin = |h: &Host, peers: &mut Peers, secs: u64, ok: &dyn Fn(&Host) -> bool| { let t = std::time::Instant::now(); while t.elapsed().as_secs() < secs && !ok(h) { h.pump(); peers.pump(h); std::thread::sleep(std::time::Duration::from_millis(20)); } };
    spin(&h, &mut peers, 20, &|h| h.get("Vm:fs", "link") == json!("up"));
    h.born("Box:a", "Box", Map::new(), "t");
    spin(&h, &mut peers, 10, &|h| !h.get("Box:a", "exwhy").is_null());
    assert!(h.get("Box:a", "exwhy").as_str().map_or(false, |t| t.contains("absent")), "a file the peer has not attached is absent, not pending: {}", h.get("Box:a", "exwhy"));
    eprintln!("id={} ex={} exwhy={} idwhy={}", h.get("Box:a", "id"), h.get("Box:a", "ex"), h.get("Box:a", "exwhy"), h.get("Box:a", "idwhy"));
    h.write("Box:a", "go", json!(true), "person");
    spin(&h, &mut peers, 10, &|h| h.get("Box:a", "outbox") == json!(0) && root.join("t7.txt").exists());
    eprintln!("outbox={} refused={} file={:?}", h.get("Box:a", "outbox"), h.get("Box:a", "refused"), std::fs::read_to_string(root.join("t7.txt")));
    assert!(root.join("t7.txt").exists(), "the file was never made");
    assert_eq!(h.get("Box:a", "outbox"), json!(0));
    for part in ["ctl", "sc", "pc"] { let _ = graphlink_shm::remove_region(&format!("/gl-{name}-{part}")); }
    let _ = std::fs::remove_dir_all(&root);
}

/// A reply built of several reads of a peer's entity, one of them a prop the owner has not published (a reply with no `tool_calls`), is still a reply: the missing part is a pending null INSIDE it,
/// the rest is there (the model's answer was `null` for ever: `LlmRequest.answer` of llm_peer.c1f). A single value made of a pending read stays pending (it is not hidden behind text or `or 0`).
#[test]
fn a_structure_with_a_pending_part_is_made_with_the_part_pending_and_a_scalar_of_a_pending_read_stays_pending() {
    let pack = "PACK pp 1\nLight.both getter: {'n': ${'tester::Thing:t'}['n'], 'm': ${'tester::Thing:t'}['missing']}\nLight.hidden getter: str(${'tester::Thing:t'}['missing'])\n";
    let mut w = World::start_with(Cfg::new(), Some(("pp", pack)));
    w.peer_changes("tester::Thing:t", { let mut m = Map::new(); m.insert("n".into(), json!(5)); m });
    w.h.born("Light:a", "Light", Map::new(), "t");
    w.wait("the structure was never made", |w| w.h.get("Light:a", "both").get("n") == Some(&json!(5)));
    assert!(w.h.get("Light:a", "hidden").is_null(), "text made of a pending read is pending, not the text of it: {}", w.h.get("Light:a", "hidden"));
}

// ---- the change log: a link publishes what was written since its cursor (#1143) ----

fn value_changes(w: &World, eid: &str) -> usize { w.changes.iter().filter(|c| matches!(c, Change::Value { eid: e, .. } if e == eid)).count() }

#[test]
fn a_turn_with_nothing_written_reads_no_entity() {
    let mut w = World::start_pre(Cfg::new(), Some(("ex", EXPORTS)), 300);
    w.wait("the entities never arrived", |w| w.replica.get("membrane::Req:p299").is_some());
    w.turns(5);
    let before = w.h.props_reads();
    w.turns(20);
    let per_turn = (w.h.props_reads() - before) as f64 / 20.0;
    assert!(per_turn < 1.0, "an idle turn read {per_turn} entities of 300 exported: the link scans what nobody wrote");
}

#[test]
fn a_write_reaches_the_peer_once_and_a_write_of_the_same_value_does_not_reach_it() {
    let mut w = World::start_pre(Cfg::new(), Some(("ex", EXPORTS)), 20);
    w.wait("the entities never arrived", |w| w.replica.get("membrane::Req:p19").is_some());
    w.turns(5);
    let first = value_changes(&w, "membrane::Req:p3");
    w.h.write("membrane::Req:p3", "v", json!(77), "t");
    w.wait("the write never arrived", |w| w.replica.get("membrane::Req:p3").map_or(false, |e| e.props.get("v") == Some(&json!(77))));
    w.turns(10);
    assert_eq!(value_changes(&w, "membrane::Req:p3"), first + 1, "one write, one change");
    w.h.write("membrane::Req:p3", "v", json!(77), "t");
    w.turns(10);
    assert_eq!(value_changes(&w, "membrane::Req:p3"), first + 1, "the same value is not a change");
    assert_eq!(w.h.log_len(), (0, 1), "what the link has read is dropped from the log");
}

#[test]
fn a_link_that_opens_late_is_given_everything_once_and_then_only_the_news() {
    let mut w = World::start_pre(Cfg::new(), Some(("ex", EXPORTS)), 50);
    w.wait("the initial state never arrived", |w| (0..50).all(|i| w.replica.get(&format!("membrane::Req:p{i}")).is_some()));
    w.turns(5);
    assert_eq!(value_changes(&w, "membrane::Req:p7"), 1, "the entity came once");
    w.h.write("membrane::Req:p7", "v", json!(5), "t");
    w.wait("the news never arrived", |w| w.replica.get("membrane::Req:p7").map_or(false, |e| e.props.get("v") == Some(&json!(5))));
    assert_eq!(value_changes(&w, "membrane::Req:p8"), 1, "an entity nobody wrote is not sent again");
}

#[test]
fn a_dropped_link_closes_its_reader_so_the_log_does_not_grow() {
    let mut c = Cfg::new(); c.window = 4; c.stall = 0.3;
    let mut w = World::start(c);
    w.turns(3);
    assert_eq!(w.h.log_len().1, 1, "one link, one reader");
    w.acks = false;
    for i in 0..200 { w.h.born(&format!("membrane::Req:s{i}"), "Req", props(i), "t"); }
    w.turns(20);
    std::thread::sleep(std::time::Duration::from_millis(450));
    w.wait("the stalled reader was never dropped", |w| w.got_bye.is_some());
    assert_eq!(w.h.log_len().1, 0, "the link is gone: its reader is closed");
    w.h.write("membrane::Req:s1", "v", json!(9), "t");
    assert_eq!(w.h.log_len().0, 0, "with no reader nothing is logged");
}
