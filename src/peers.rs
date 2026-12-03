//! The seat's local peers over shared memory (docs/graph-link.md, section 18): the one native piece of the move to GraphLink. For each peer the owner declares (the fact `peers`) the
//! seat makes the control rings and its own cell table, runs a `graphlink_core::Link` over the rings, and shows the peer as `Vm:<its namespace>` (a `link` of `up` or `gone`). It is
//! driven from the loop's per-turn callback on the engine's thread (`Peers::pump`): it never waits, starts no thread, and every decision is the engine's.
#![cfg(unix)]
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use graphlink_core::frame::{Op, Target, VERSION};
use graphlink_core::link::{Event, Link, Me};
use graphlink_core::transport::Transport;
use graphlink_shm::{cells::{CellState, Cells, CellsReader, Reclaim}, Shm};
use serde_json::{json, Map, Value as J};

/// The first `n` bytes of `s`, on a character boundary (a feed row's `new`, clipped so a page fits the link).
fn clip_text(s: &str, n: usize) -> String { if s.len() <= n { return s.to_string(); } let mut e = n; while !s.is_char_boundary(e) { e -= 1; } s[..e].to_string() }

use crate::fields::LinkVal;
use crate::host::Host;

/// who the writes of the peer driver are, in the journal
const WRITER: &str = "link:peer";

struct Peer {
    name: String,
    /// the control rings; `None` only for the moment between a process ending and the rings being made again
    ctl: Option<Shm>,
    ring: usize,
    seat_ns: String,
    /// the process the owner declared for this peer, and the numbers for starting it again
    sup: Option<Supervisor>,
    /// the seat's own cell table for this peer (the peer maps it read-only): one cell per `(eid, prop)` the peer subscribed to, and one per entity (`eid` and an empty prop)
    cells: Cells,
    /// what the peer asked for: a node or a prefix, and the props it named (all when none)
    subs: Vec<(Target, Option<Vec<String>>)>,
    /// what is in the cells now: key -> (revision, value, state); a cell is rewritten only when its value or state changes
    published: HashMap<String, (f64, J, CellState)>,
    /// cells that did not fit (the table was full): kept, and written again once slots are freed (key -> value, state)
    pending: HashMap<String, (J, CellState)>,
    /// the two halves of reclaiming slots (graphlink docs/shared-memory.md, 4b): what this end has acknowledged of the peer's removals
    reclaim: Reclaim,
    /// the peer's own cell table (it makes `/gl-<name>-pc`; mapped read-only once it exists), and the owner's numbers for reading it
    reader: Option<CellsReader>,
    spins: u64,
    depth: usize,
    /// what the seat has asked this peer for: node -> the props named in the `sub` sent
    asked: HashMap<String, Vec<String>>,
    /// the revision of each peer cell already given to the engine (key -> revision)
    seen: HashMap<String, f64>,
    /// the nodes the engine was told are gone or refused (so it is told once)
    told_down: HashSet<String>,
    /// cells that could not be read (reported once each)
    reported: HashSet<String>,
    link: Link,
    /// the peer's namespace, from its hello
    ns: Option<String>,
    gone: bool,
    /// with a door secret: the namespace the owner declared for this peer (its token says it), and the secret every hello is checked against
    declared: Option<String>,
    secret: Option<Vec<u8>>,
    /// what the owner declared for this peer (`grants` in the fact, validated), minted into its token
    declared_grants: Option<Vec<String>>,
    /// the `grants` claim of the verified hello (entity-id prefixes, `*` for all); empty without a door secret or a claim. The seat only carries it to the policy.
    grants: Vec<String>,
    /// a hello that failed its check: the link is closed and nothing the peer sends is taken
    refused: bool,
    /// the writes the seat sent this peer that it has not answered: wid -> the writer's entity (the peer's refusal goes back to it)
    waiting: HashMap<String, String>,
    /// the counter that names the seat's writes to this peer
    next_wid: u64,
}

/// The process of a declared peer (`run` in the fact `peers`): started by the seat, started again after the owner's wait when it exits, given up on after the owner's number of restarts. The
/// count starts again from zero when a process had stayed up the owner's time. Every number is the owner's; there are no defaults.
struct Supervisor { argv: Vec<String>, wait: Duration, max: u64, reset: Duration, child: Option<std::process::Child>, started: Instant, restarts: u64, restart_at: Option<Instant>, gave_up: bool }

impl Supervisor {
    fn from_decl(name: &str, o: &Map<String, J>) -> Result<Option<Supervisor>, String> {
        let Some(r) = o.get("run") else { return Ok(None) };
        let r = r.as_object().ok_or_else(|| format!("peers: `run` of {name:?} must be {{argv, restart_wait_s, max_restarts, reset_after_s}}"))?;
        let argv: Vec<String> = r.get("argv").and_then(J::as_array).filter(|a| !a.is_empty()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>()).filter(|a| !a.is_empty())
            .ok_or_else(|| format!("peers: `run.argv` of {name:?} must be a non-empty list of strings (the program and its arguments)"))?;
        let secs = |k: &str| r.get(k).and_then(J::as_f64).filter(|n| *n > 0.0 && n.is_finite());
        let (wait, reset, max) = (secs("restart_wait_s"), secs("reset_after_s"), r.get("max_restarts").and_then(J::as_u64));
        let mut missing = vec![];
        if wait.is_none() { missing.push("restart_wait_s (seconds above zero)"); }
        if max.is_none() { missing.push("max_restarts (a whole number; 0 means never start it again)"); }
        if reset.is_none() { missing.push("reset_after_s (seconds above zero)"); }
        let (Some(wait), Some(reset), Some(max)) = (wait, reset, max) else { return Err(format!("peers: `run` of {name:?} needs {}: the owner's numbers, there are no defaults", missing.join(", "))) };
        Ok(Some(Supervisor { argv, wait: Duration::from_secs_f64(wait), max, reset: Duration::from_secs_f64(reset), child: None, started: Instant::now(), restarts: 0, restart_at: None, gave_up: false }))
    }

    /// Start the process; it learns who started it (`GRAPHLINK_PARENT`), so a program such as the bridge can end with the seat. A start that fails counts like a process that exits.
    fn start(&mut self, name: &str) {
        let mut cmd = std::process::Command::new(&self.argv[0]);
        cmd.args(&self.argv[1..]).env("GRAPHLINK_PARENT", std::process::id().to_string()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
        match cmd.spawn() {
            Ok(c) => { self.child = Some(c); self.started = Instant::now(); }
            Err(e) => { eprintln!("cliffvm: peer {name}: cannot start {:?}: {e}", self.argv[0]); self.ended(name, "did not start"); }
        }
    }

    /// The process is over (it exited, or could not start): when to try again, or that the seat gives up.
    fn ended(&mut self, name: &str, how: &str) {
        self.child = None;
        if self.started.elapsed() >= self.reset { self.restarts = 0; }
        if self.restarts >= self.max {
            self.gave_up = true;
            eprintln!("cliffvm: peer {name}: its process {how} and the {} restarts the owner allowed are used: giving up", self.max);
        } else {
            self.restarts += 1;
            self.restart_at = Some(Instant::now() + self.wait);
            eprintln!("cliffvm: peer {name}: its process {how}; starting it again in {:?} (restart {} of {})", self.wait, self.restarts, self.max);
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) { if let Some(c) = self.child.as_mut() { let _ = c.kill(); let _ = c.wait(); } }
}

pub struct Peers {
    list: Vec<Peer>,
    /// the foreign keys the engine reads (from `link_notices`): node -> props; each goes to the peer that owns the namespace
    wanted: BTreeMap<String, Vec<String>>,
}

fn field(o: &Map<String, J>, name: &str, k: &str) -> Result<u64, String> {
    o.get(k).and_then(J::as_u64).filter(|n| *n > 0).ok_or_else(|| format!("peers: `{k}` of {name:?} must be a number above zero (the owner's number: there is no default)"))
}

impl Peers {
    /// The fact `peers`: a list of `{name, ring_bytes, slots, key_cap, val_cap, spins, depth}`, each with an optional `grants` (a list of non-empty strings: entity-id prefixes the peer may write, `"*"` for every prefix; with a door secret it is minted into the peer's token as the `grants` claim, and a verified hello's claim reaches the write policy as the property `grants` of the `LinkWrite` question; no key, no claim, an empty list) (all the owner's numbers: the first four size the seat's side, `spins` and `depth` say how the seat reads the peer's cell table); the seat makes the regions `/gl-<name>-ctl` (the control rings) and `/gl-<name>-sc` (its cell table).
    pub fn from_fact(seat_ns: &str, v: &J, auth: Option<crate::admin::PeerAuth>, now: f64) -> Result<Peers, String> {
        let items = v.as_array().ok_or("peers: the fact must be a list of {name, ring_bytes, slots, key_cap, val_cap}")?;
        let mut list = vec![];
        for item in items {
            let o = item.as_object().ok_or("peers: each peer is an object {name, ring_bytes, slots, key_cap, val_cap}")?;
            let name = o.get("name").and_then(J::as_str).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).ok_or("peers: `name` of a peer must be letters, digits, `-` and `_`")?;
            if format!("/gl-{name}-ctl").len() > 31 { return Err(format!("peers: the name {name:?} is too long (a region name is at most 31 bytes: /gl-<name>-ctl)")); }
            let ring = field(o, name, "ring_bytes")? as usize;
            let (slots, key_cap, val_cap) = (field(o, name, "slots")?, field(o, name, "key_cap")?, field(o, name, "val_cap")?);
            let (spins, depth) = (field(o, name, "spins")?, field(o, name, "depth")? as usize);
            let sup = Supervisor::from_decl(name, o)?;
            let declared_grants = match o.get("grants") {
                None => None,
                Some(g) => Some(g.as_array().filter(|a| a.iter().all(|x| x.as_str().map_or(false, |s| !s.is_empty()))).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>())
                    .ok_or_else(|| format!("peers: `grants` of {name:?} must be a list of non-empty strings (entity-id prefixes; \"*\" is every prefix)"))?),
            };
            // with a door secret a peer's namespace is declared: the seat mints the peer's token with it (`ns` claim), and a hello must carry that token
            let declared = match &auth {
                None => None,
                Some(a) => {
                    let ns = o.get("ns").and_then(J::as_str).filter(|n| !n.is_empty() && !n.contains("::") && *n != seat_ns).ok_or_else(|| format!("peers: `ns` of {name:?} must be the peer's namespace (a name without `::`, not {seat_ns:?}): the seat has a door secret, so a peer's token names the namespace it may own"))?;
                    std::fs::create_dir_all(&a.dir).map_err(|e| format!("peers: {}: {e}", a.dir.display()))?;
                    let mut claims = vec![("ns", json!(ns))];
                    if let Some(g) = &declared_grants { claims.push(("grants", json!(g))); }
                    let token = crate::jwt::mint_with(&a.secret, &format!("peer:{name}"), name, &claims, a.ttl, now)?;
                    crate::admin::replace_private(&a.dir.join(format!("{name}.token")), &token)?;
                    Some(ns.to_string())
                }
            };
            let (key_cap, val_cap) = (u32::try_from(key_cap).map_err(|_| "peers: `key_cap` is too big")?, u32::try_from(val_cap).map_err(|_| "peers: `val_cap` is too big")?);
            let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            // the names are THIS seat's (the owner declared them for it): what a dead seat left behind under them is removed first
            for part in ["ctl", "sc"] { graphlink_shm::remove_region(&format!("/gl-{name}-{part}")).map_err(|e| format!("peers: {name}: {e}"))?; }
            let mut ctl = Shm::create(format!("/gl-{name}-ctl"), ring).map_err(|e| format!("peers: {name}: {e}"))?;
            let cells = Cells::create(format!("/gl-{name}-sc"), slots, key_cap, val_cap, epoch).map_err(|e| format!("peers: {name}: {e}"))?;
            let mut link = Link::new(Me { ns: seat_ns.into(), build: format!("cliffvm {}", env!("CARGO_PKG_VERSION")), epoch: epoch as f64, support: vec![VERSION], initiator: true });
            ctl.send(&link.open()).map_err(|e| format!("peers: {name}: {e}"))?;
            list.push(Peer { name: name.to_string(), ctl: Some(ctl), ring, seat_ns: seat_ns.to_string(), sup, cells, pending: HashMap::new(), reclaim: Reclaim::new(), subs: vec![], published: HashMap::new(), reader: None, spins, depth, asked: HashMap::new(), seen: HashMap::new(), told_down: HashSet::new(), reported: HashSet::new(), link, ns: None, gone: false, declared, secret: auth.as_ref().map(|a| a.secret.clone()), declared_grants, grants: vec![], refused: false, waiting: HashMap::new(), next_wid: 1 });
            // the rings and the table exist now: the process the owner declared can attach
            let nm = name.to_string();
            if let Some(sup) = list.last_mut().and_then(|p| p.sup.as_mut()) { sup.start(&nm); }
        }
        Ok(Peers { list, wanted: BTreeMap::new() })
    }

    /// One turn of every peer: take the frames that arrived, tell the engine what they mean, answer. Never waits.
    pub fn pump(&mut self, h: &Host) {
        // what the engine reads from other namespaces, since the last turn
        let (subs, unsubs, _due) = h.link_notices();
        for n in subs { if let Some(eid) = n["eid"].as_str() { let e = self.wanted.entry(eid.to_string()).or_default(); for p in n["props"].as_array().into_iter().flatten().filter_map(J::as_str) { if !e.iter().any(|x| x == p) { e.push(p.to_string()); } } } }
        for n in unsubs {
            let Some(eid) = n["eid"].as_str() else { continue };
            if let Some(e) = self.wanted.get_mut(eid) { let drop: Vec<&str> = n["props"].as_array().into_iter().flatten().filter_map(J::as_str).collect(); e.retain(|p| !drop.contains(&p.as_str())); if e.is_empty() { self.wanted.remove(eid); } }
        }
        // the writes setters made to entities of other namespaces: each goes to the peer that owns the namespace (the id on the wire has its namespace, as every other op)
        let mine: Vec<String> = self.list.iter().filter_map(|p| p.ns.clone()).collect();
        for (id, prop, value, by) in h.take_forwarded(&|ns| mine.iter().any(|m| m == ns)) {
            let ns = id.split_once("::").map_or("", |x| x.0).to_string();
            match self.list.iter_mut().find(|p| !p.gone && p.link.is_open() && p.ns.as_deref() == Some(ns.as_str())) {
                Some(p) => {
                    let wid = p.next_wid.to_string(); p.next_wid += 1;
                    if let Ok(f) = p.link.send(vec![Op::Wr { wid: wid.clone(), id, prop, value }]) { p.say(&f); p.waiting.insert(wid, by); }
                }
                None => h.refuse(&by, format!("refused: {ns} is not connected: nothing owns {id}, the write was not made")),
            }
        }
        for p in self.list.iter_mut() {
            p.supervise(h);
            loop {
                match p.ctl.as_mut().map_or(Ok(None), |c| c.recv()) {
                    Ok(None) => break,
                    Ok(Some(frame)) => {
                        let (events, reply) = p.link.receive(frame);
                        if let Some(r) = reply { p.say(&r); }
                        for ev in events { p.event(h, ev); }
                    }
                    Err(e) => { eprintln!("cliffvm: peer {}: {e}", p.name); p.go(h); break; }
                }
            }
            if !p.gone && p.ctl.as_ref().map_or(true, |c| c.is_closed()) { p.go(h); }
            if !p.gone && (!p.subs.is_empty() || p.holds_cells()) { p.publish(h); }
            if !p.gone && p.link.is_open() { p.ask(&self.wanted); p.follow(h); }
        }
    }
}

impl Peer {
    fn say(&mut self, f: &graphlink_core::frame::Frame) { if let Some(c) = self.ctl.as_mut() { let _ = c.send(f); } }

    /// Watch the peer's process: when it ends the peer is gone (its `Vm` says so), and after the owner's wait the rings and the link are made again, new, for the process that starts.
    fn supervise(&mut self, h: &Host) {
        let Some(sup) = self.sup.as_mut() else { return };
        if let Some(child) = sup.child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let how = format!("exited ({status})");
                    sup.ended(&self.name, &how);
                    if !self.gone { self.go(h); }
                }
                Ok(None) => return,
                Err(e) => { eprintln!("cliffvm: peer {}: cannot watch its process: {e}", self.name); return; }
            }
        }
        let Some(sup) = self.sup.as_mut() else { return };
        if sup.child.is_none() && !sup.gave_up && sup.restart_at.map_or(false, |t| Instant::now() >= t) {
            sup.restart_at = None;
            match self.fresh_rings() {
                Ok(()) => { let name = self.name.clone(); if let Some(sup) = self.sup.as_mut() { sup.start(&name); } }
                Err(e) => { eprintln!("cliffvm: peer {}: cannot make the control rings again: {e}", self.name); if let Some(sup) = self.sup.as_mut() { let n = self.name.clone(); sup.ended(&n, "could not be given new rings"); } }
            }
        }
    }

    /// New control rings and a new link for a process that starts again: the old rings belonged to the old process (the old end is dropped first: dropping it removes its name). What the old link had
    /// asked, and what the engine was told, is forgotten; the seat's own cell table stays (it is the seat's).
    fn fresh_rings(&mut self) -> Result<(), String> {
        self.ctl = None;
        graphlink_shm::remove_region(&format!("/gl-{}-ctl", self.name))?;
        let mut ctl = Shm::create(format!("/gl-{}-ctl", self.name), self.ring)?;
        let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut link = Link::new(Me { ns: self.seat_ns.clone(), build: format!("cliffvm {}", env!("CARGO_PKG_VERSION")), epoch: epoch as f64, support: vec![VERSION], initiator: true });
        ctl.send(&link.open())?;
        self.ctl = Some(ctl);
        self.link = link;
        self.subs.clear();
        self.asked.clear();
        self.seen.clear();
        self.told_down.clear();
        self.reader = None;
        self.reclaim = Reclaim::new();
        self.pending.clear();
        self.refused = false;
        Ok(())
    }

    fn eid(&self) -> Option<String> { self.ns.as_ref().map(|n| format!("Vm:{n}")) }

    fn event(&mut self, h: &Host, ev: Event) {
        if self.refused { return; }
        match ev {
            Event::Opened { peer_ns, peer_build, peer_epoch, peer_token, .. } => {
                // with a door secret the hello's token must verify and name the namespace the owner declared for this peer; the peer is told only `refused: auth`, the reason goes to the log
                if let Some(secret) = self.secret.as_ref() {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                    let verdict = graphlink_auth::check_hello(peer_token.as_deref(), &peer_ns, &["membrane"], secret, now)
                        .and_then(|claims| if self.declared.as_deref() == Some(peer_ns.as_str()) { Ok(claims) } else { Err(format!("namespace: this peer was declared for {:?}, not {peer_ns:?}", self.declared)) });
                    match verdict {
                        Ok(claims) => self.grants = claims.get("grants").and_then(J::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
                        Err(why) => {
                        eprintln!("cliffvm: peer {}: hello refused: {why}", self.name);
                        self.refused = true;
                        if let Ok(f) = self.link.send(vec![Op::Bye { why: "refused: auth".into() }]) { self.say(&f); if let Some(c) = self.ctl.as_mut() { c.flush(); } }
                        return;
                        }
                    }
                }
                let eid = format!("Vm:{peer_ns}");
                let mut props = Map::new();
                props.insert("link".into(), json!("up"));
                props.insert("peer_name".into(), json!(self.name));
                props.insert("peer_build".into(), json!(peer_build));
                props.insert("peer_epoch".into(), json!(peer_epoch));
                if h.get(&eid, "link").is_null() { h.born(&eid, "Vm", props, WRITER); } else { h.write(&eid, "link", json!("up"), WRITER); }
                h.set_linked(&peer_ns, true);   // a write to an entity of this namespace is carried from now on
                self.ns = Some(peer_ns);
                self.gone = false;
            }
            Event::Closed { .. } | Event::Failed { .. } => self.go(h),
            Event::Op(Op::Sub { target, props, .. }) => {
                self.subs.retain(|(t, _)| *t != target);   // the same target again replaces the props it named
                self.subs.push((target, props));
            }
            Event::Op(Op::Unsub { target }) => self.subs.retain(|(t, _)| *t != target),
            Event::Op(Op::Wr { wid, id, prop, value }) => self.forwarded(h, wid, id, prop, value),
            // the peer's verdict of a write the seat sent it: a refusal is the writer's, as for any refused write
            Event::Op(Op::Res { wid, refused }) => { if let Some(by) = self.waiting.remove(&wid) { if let Some(why) = refused { h.refuse(&by, if why.starts_with("refused") { why } else { format!("refused: {why}") }); } } }
            // the peer asks for the AUTHORED feed since a seq (a mind batching what changed): answer with a `page` of the rows the peer SUBSCRIBED to (its interest), BOUNDED (the newest 128, each `new` clipped): the feed is the whole graph and a mind does not want the seat's churn, and a page of the whole ring cannot cross the link
            Event::Op(Op::Changes { qid, since }) => {
                let mut rows: Vec<J> = h.feed(since as i64).into_iter().filter(|r| {
                    let eid = r.get("eid").and_then(J::as_str).unwrap_or("");
                    let prop = r.get("prop").and_then(J::as_str).unwrap_or("");
                    !eid.is_empty() && self.subs.iter().any(|(t, props)| {
                        let hit = match t {
                            Target::Prefix(p) => eid.starts_with(p.as_str()),
                            Target::Id(i) => eid == i.as_str() || eid.starts_with(&format!("{i}:")),
                        };
                        hit && props.as_ref().map_or(true, |ps| ps.iter().any(|x| x == prop))
                    })
                }).collect();
                if rows.len() > 128 { let at = rows.len() - 128; rows.drain(..at); }
                for r in rows.iter_mut() {
                    if let Some(o) = r.as_object_mut() {
                        let t = match o.get("new") { Some(J::String(s)) => s.clone(), Some(v @ (J::Array(_) | J::Object(_))) => v.to_string(), _ => continue };
                        if t.len() > 240 { o.insert("new".into(), json!(clip_text(&t, 240))); }
                    }
                }
                if let Ok(f) = self.link.send(vec![Op::Page { qid, rows, next: None, total: Some(h.feed_head() as u64) }]) { self.say(&f); }
            }
            _ => {}
        }
    }

    /// Tell the peer what the engine reads of its namespace: a `sub` for each node (again when the props change), an `unsub` for a node nothing reads any more.
    fn ask(&mut self, wanted: &BTreeMap<String, Vec<String>>) {
        let Some(ns) = self.ns.clone() else { return };
        let mine = |eid: &str| eid.split_once("::").map_or(false, |(n, _)| n == ns);
        let mut ops = vec![];
        for (eid, props) in wanted.iter().filter(|(e, _)| mine(e)) {
            if self.asked.get(eid) != Some(props) { ops.push(Op::Sub { target: Target::Id(eid.clone()), props: Some(props.clone()), limit: None }); self.asked.insert(eid.clone(), props.clone()); }
        }
        let dropped: Vec<String> = self.asked.keys().filter(|e| !wanted.contains_key(*e)).cloned().collect();
        for eid in dropped { ops.push(Op::Unsub { target: Target::Id(eid.clone()) }); self.asked.remove(&eid); self.seen.retain(|k, _| !k.starts_with(&format!("{eid}\u{1}"))); self.told_down.remove(&eid); }
        if !ops.is_empty() { if let Ok(f) = self.link.send(ops) { self.say(&f); } }
    }

    /// Read the peer's cells for what was asked and give the engine every value whose revision is newer than the last one it was given (`feed_val`: a replica, never stored).
    fn follow(&mut self, h: &Host) {
        if self.reader.is_none() { self.reader = CellsReader::attach(format!("/gl-{}-pc", self.name)).ok(); }
        let Some(reader) = self.reader.as_ref() else { return };
        let (spins, depth) = (self.spins, self.depth);
        let seen_removals = Reclaim::before(reader);
        let mut feed: Vec<(String, LinkVal, f64)> = vec![];
        for (eid, props) in self.asked.iter() {
            let ekey = format!("{eid}\u{1}");
            match reader.get(&ekey, spins, depth) {
                Ok(Some(c)) if c.state != CellState::Live => {
                    if self.told_down.insert(eid.clone()) { feed.push((eid.clone(), if c.state == CellState::Gone { LinkVal::Gone } else { LinkVal::Refused(c.value.as_str().unwrap_or("refused").to_string()) }, c.rev)); }
                    continue;
                }
                Ok(Some(_)) => { if self.told_down.remove(eid) { self.seen.retain(|k, _| !k.starts_with(&ekey)); } }   // back after being gone: everything is given again
                Ok(None) => {}
                Err(e) => { if self.reported.insert(ekey.clone()) { eprintln!("cliffvm: peer {}: cell {ekey:?}: {e}", self.name); } continue; }
            }
            let mut map = Map::new();
            let mut rev = 0f64;
            for prop in props {
                let key = format!("{eid}\u{1}{prop}");
                match reader.get(&key, spins, depth) {
                    Ok(Some(c)) if c.state == CellState::Live => {
                        if self.seen.get(&key).map_or(true, |r| c.rev > *r) { self.seen.insert(key, c.rev); rev = rev.max(c.rev); map.insert(prop.clone(), c.value); }
                    }
                    Ok(Some(c)) => { if self.reported.insert(key.clone()) { eprintln!("cliffvm: peer {}: cell {key:?} is {:?}: {}", self.name, c.state, c.value); } }
                    Ok(None) => {}
                    Err(e) => { if self.reported.insert(key.clone()) { eprintln!("cliffvm: peer {}: cell {key:?}: {e}", self.name); } }
                }
            }
            if !map.is_empty() { feed.push((eid.clone(), LinkVal::Props(map), rev)); }
        }
        for (eid, val, rev) in feed { h.feed_val(&eid, val, rev); }
        // what was asked has been read, the removals up to the count read first are seen: say so in the seat's table, and free the slots the peer has acknowledged
        if let Err(e) = self.reclaim.after(seen_removals, reader, &mut self.cells, spins, depth) { if self.reported.insert("reclaim".into()) { eprintln!("cliffvm: peer {}: reclaiming slots: {e}", self.name); } }
    }

    /// A write the peer asks for: it becomes a `LinkWrite` (a question), the c1f verdict decides (packs/link.c1f, the fact `peer_writes`), and the seat applies an accepted one as an ordinary outside
    /// write with the writer `link:<peer>`. A node of another namespace is never written. The peer gets a receipt either way.
    fn forwarded(&mut self, h: &Host, wid: String, id: String, prop: String, value: J) {
        let refused = (|| -> Option<String> {
            let Some(ns) = self.ns.clone() else { return Some("refused: the peer has not said who it is (no hello yet)".into()) };
            if id.split_once("::").map_or(false, |(n, _)| n != "membrane") { return Some(format!("not a node of this seat: {id}")); }
            let q = format!("LinkWrite:{}:{}", self.name, wid);
            let mut props = Map::new();
            for (k, v) in [("peer", json!(ns)), ("id", json!(id)), ("prop", json!(prop)), ("value", value.clone()), ("grants", json!(self.grants))] { props.insert(k.into(), v); }
            h.born(&q, "LinkWrite", props, WRITER);
            let verdict = h.get(&q, "verdict");
            h.write(&q, "retire", json!(true), WRITER);   // the question has its answer: it goes
            if verdict.as_str() == Some("accept") {
                let writer = format!("link:{ns}");
                // an outside write to an entity that does not exist is dropped when a pack owns its class: the peer would get `accepted` and nothing would happen, so the driver makes it first (as it makes the `LinkWrite` above)
                if !h.exists(&id) { h.born(&id, &crate::host::class_of_eid(&id), Map::new(), &writer); }
                h.write(&id, &prop, value, &writer);
                None
            }
            else { Some(verdict.as_str().map(str::to_string).unwrap_or_else(|| "refused: the policy gave no verdict".into())) }
        })();
        if let Ok(f) = self.link.send(vec![Op::Res { wid, refused }]) { self.say(&f); }
    }

    /// Write what the peer subscribed to into the seat's cell table: each node's cells, for the props it named (all when none), whose value changed since the last turn.
    fn publish(&mut self, h: &Host) {
        if !self.pending.is_empty() { self.retry(); }
        let mut eids: Vec<String> = vec![];
        for (t, _) in &self.subs {
            match t { Target::Id(e) => eids.push(e.clone()), Target::Prefix(p) => eids.extend(h.eids_with_prefix(p)) }
        }
        eids.sort();
        eids.dedup();
        for eid in &eids {
            // a node another namespace owns is not the seat's to publish (a replica of the peer's own node would go straight back to it)
            if eid.split_once("::").map_or(false, |(ns, _)| ns != "membrane") { continue; }
            let wanted = self.wanted_props(eid);
            match h.entity_props(&eid) {
                None => self.cell(&format!("{eid}\u{1}"), CellState::Gone, json!(null)),
                Some(props) => {
                    self.cell(&format!("{eid}\u{1}"), CellState::Live, json!(true));
                    for (k, v) in props.iter().filter(|(k, _)| wanted.as_ref().map_or(true, |w| w.contains(k))) { self.cell(&format!("{eid}\u{1}{k}"), CellState::Live, v.clone()); }
                }
            }
        }
        // A cell the peer no longer has a claim to becomes Gone, so its slot can be reclaimed once the peer has seen it: the node was retired (its props too, not only its node cell), the peer
        // unsubscribed it (no subscription covers it any more), or the peer no longer names the prop. A prefix lists the loaded entities, so one that is merely unloaded still has its props.
        let mut exists: HashMap<String, bool> = HashMap::new();
        let mut stale: Vec<String> = vec![];
        for (k, (_, _, st)) in &self.published {
            if *st != CellState::Live { continue; }
            let Some((e, p)) = k.split_once('\u{1}') else { continue };
            let covered = self.subs.iter().any(|(t, _)| match t { Target::Id(x) => x == e, Target::Prefix(pf) => e.starts_with(pf.as_str()) });
            let there = *exists.entry(e.to_string()).or_insert_with(|| h.entity_props(e).is_some());
            let gone = !covered || !there || (!p.is_empty() && self.wanted_props(e).map_or(false, |w| !w.iter().any(|x| x == p)));
            if gone { stale.push(k.clone()); }
        }
        stale.sort();
        for k in stale { self.cell(&k, CellState::Gone, json!(null)); }
    }

    /// The props the peer named for a node, over every subscription that covers it: `None` when one of them names none (all of them).
    fn wanted_props(&self, eid: &str) -> Option<Vec<String>> {
        let named: Vec<&Option<Vec<String>>> = self.subs.iter().filter(|(t, _)| match t { Target::Id(e) => e == eid, Target::Prefix(p) => eid.starts_with(p.as_str()) }).map(|(_, p)| p).collect();
        if named.iter().any(|p| p.is_none()) { None } else { Some(named.iter().filter_map(|p| p.as_ref()).flatten().cloned().collect()) }
    }

    /// Cells that are still Live or waiting for a slot: they need a turn of `publish` even when the peer has no subscription left.
    fn holds_cells(&self) -> bool { !self.pending.is_empty() || self.published.values().any(|(_, _, st)| *st == CellState::Live) }

    /// One cell: written when its value or state differs from what is there, at the next revision. A value larger than a slot is the table's business (graphlink-shm stores it in more slots), so what is
    /// left to refuse is a key that cannot be named (a `Refused` cell that says why); a table with no room for it yet keeps the cell, and it is written once slots are freed.
    fn cell(&mut self, key: &str, state: CellState, value: J) {
        let (rev, same) = match self.published.get(key) { Some((r, v, st)) => (*r, *st == state && *v == value), None => (0.0, false) };
        if same { return; }
        let rev = rev + 1.0;
        let wrote = match state {
            CellState::Live => self.cells.put(key, rev, &value),
            CellState::Gone => self.cells.mark(key, rev, CellState::Gone, ""),
            CellState::Refused => self.cells.mark(key, rev, CellState::Refused, value.as_str().unwrap_or("")),
        };
        match wrote {
            Ok(()) => { self.published.insert(key.to_string(), (rev, value, state)); self.pending.remove(key); }
            Err(why) if state == CellState::Live && !why.starts_with("the table is full") => {
                // the value cannot be stored at all (the key is over its capacity): the cell says so, instead of keeping an old value. A table that is full is not this: room comes back (below)
                let reason = json!(why);
                // what is remembered is what was ASKED (a live value), so an unchanged value that does not fit is not written again every turn
                if self.cells.mark(key, rev, CellState::Refused, &why).is_ok() { self.published.insert(key.to_string(), (rev, value, state)); self.pending.remove(key); }
                else { self.keep(key, value, state, &reason); }   // not even that fits: the table is full
            }
            Err(why) => self.keep(key, value, state, &json!(why)),
        }
    }

    /// A cell that could not be written (the table is full): remember it, say so once, and write it again once the peer has acknowledged removals and slots are freed.
    fn keep(&mut self, key: &str, value: J, state: CellState, why: &J) {
        self.pending.insert(key.to_string(), (value, state));
        // `retry` takes the whole `pending` map and writes each cell again, so "was it already waiting" cannot say whether the cell was reported: `reported` does
        if self.reported.insert(format!("full\u{1}{key}")) { eprintln!("cliffvm: peer {}: cannot publish {key:?} yet: {why}", self.name); }
    }

    fn retry(&mut self) {
        for (key, (value, state)) in std::mem::take(&mut self.pending) { self.cell(&key, state, value); }
    }

    /// the peer is gone: its `Vm` stays (a peer is durable), its `link` says so
    fn go(&mut self, h: &Host) {
        self.gone = true;
        if let Some(ns) = self.ns.clone() { h.set_linked(&ns, false); }
        for (_, by) in std::mem::take(&mut self.waiting) { h.refuse(&by, format!("refused: {} left before it answered the write", self.ns.clone().unwrap_or_default())); }
        if let Some(eid) = self.eid() { h.write(&eid, "link", json!("gone"), WRITER); }
    }
}
