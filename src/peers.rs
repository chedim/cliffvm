//! The seat's local peers over shared memory (docs/graph-link.md, section 18): the one native piece of the move to GraphLink. For each peer the owner declares (the fact `peers`) the
//! seat makes the control rings, runs a `graphlink_core::Link` over them, and shows the peer as `Vm:<its namespace>` (a `link` of `up` or `gone`). It is driven from the loop's per-turn callback
//! on the engine's thread (`Peers::pump`): it never waits, starts no thread, and every decision is the engine's.
//!
//! Two ways to share the graph with a peer, told apart by the owner's declaration and by what the hello settles on: - **Version 1, cells** (a peer with no `v2` in its entry): the seat also makes its cell table `/gl-<name>-sc` and reads the peer's `/gl-<name>-pc`; one cell per `(entity, prop)`, a fixed number of slots
//!   (graphlink docs/shared-memory.md). The table exists from the declaration, because such a peer attaches it before it has read the seat's hello.
//! - **Version 2, events** (an entry with `v2`: graphlink docs/events-v2.md): the seat offers 2 in its hello; when the link settles on 2 no cell region is made and there is NO subscription. The seat is the
//!   OWNER of what its packs `EXPORT` (the peer is given all of it when it joins, then every change: a dirty set, one `val` per changed entity, a round closed by `end`, a bounded queue, the ack window, the
//!   stalled-reader rule, chunking of a value too big for a frame) and the REPLICA of what the peer exports (its `val`s are kept in a replica; the engine is given, with `feed_val`, what it reads of it). A peer
//!   declared `v2` that speaks only 1 gets its cell table when the hello settles on 1, if the entry names the table's numbers; otherwise it is refused (`refused: version`).
//! - **Routes (the host resolver)**: the fact `routes` says where a namespace no peer owns is reached — a router. The first time the engine reads a node of such a namespace, the seat makes a peer for it
//!   and starts `graphlink-bridge connect <router> --seek <namespace> --seek-ttl <n>` (built from the route's own numbers): the router fronts the namespace and forwards to its owner, directly or through
//!   another router. The owner, and the graph, never see a router. Every number in a route is the owner's; there are no defaults.
#![cfg(unix)]
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use graphlink_core::coalesce::{Owner, OwnerLimits, State};
use graphlink_core::frame::{Op, Target, V2, VERSION};
use graphlink_core::link::{Event, Link, Me};
use graphlink_core::replica::{Change, ReaderLimits, Replica, Seen};
use graphlink_core::transport::Transport;
use graphlink_shm::{cells::{CellState, Cells, CellsReader, Reclaim}, Shm};
use serde_json::{json, Map, Value as J};

/// The subscriptions of a version 1 peer, by what they name.
struct SubIndex<'a> { ids: HashMap<&'a str, Vec<&'a Option<Vec<String>>>>, prefixes: Vec<(&'a str, &'a Option<Vec<String>>)> }
impl<'a> SubIndex<'a> {
    fn new(subs: &'a [(Target, Option<Vec<String>>)]) -> SubIndex<'a> {
        let mut ids: HashMap<&str, Vec<&Option<Vec<String>>>> = HashMap::new();
        let mut prefixes: Vec<(&str, &Option<Vec<String>>)> = vec![];
        for (t, p) in subs { match t { Target::Id(e) => ids.entry(e.as_str()).or_default().push(p), Target::Prefix(pf) => prefixes.push((pf.as_str(), p)) } }
        SubIndex { ids, prefixes }
    }
    /// Whether some subscription covers the node.
    fn covers(&self, eid: &str) -> bool { self.ids.contains_key(eid) || self.prefixes.iter().any(|(p, _)| eid.starts_with(p)) }
    /// The props the peer named for a node, over every subscription that covers it: `None` when one of them names none (all of them).
    fn wanted(&self, eid: &str) -> Option<Vec<String>> {
        let named = self.ids.get(eid).into_iter().flatten().copied().chain(self.prefixes.iter().filter(|(p, _)| eid.starts_with(p)).map(|(_, n)| *n));
        let mut out: Vec<String> = vec![];
        for n in named { match n { None => return None, Some(v) => out.extend(v.iter().cloned()) } }
        Some(out)
    }
}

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
    /// the seat's own cell table for this peer (the peer maps it read-only): one cell per `(eid, prop)` the peer subscribed to, and one per entity (`eid` and an empty prop). A version 1 link's: made when the
    /// peer is declared, or, for a peer declared with `v2`, when its hello settles on 1; a v2 link has none
    cells: Option<Cells>,
    /// the numbers of the cell table (the owner's); `None` for a peer declared with `v2` and no table: it can only be spoken to in version 2
    table: Option<Table>,
    /// the owner's numbers for a version 2 link (`v2` in the fact); with them the seat offers 2 in its hello and makes no cell region unless the peer speaks only 1
    v2: Option<V2Decl>,
    /// the version 2 link of the peer now connected (events: the seat is the owner of what the peer subscribed to and the replica of what it follows)
    run2: Option<V2Run>,
    /// the seat's clock for the link's rules, in seconds
    clock0: Instant,
    /// the frames the seat made this turn (a turn that received frames and made none says `ack` in an empty frame)
    sent_now: u64,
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
    /// the SIGNAL channel (docs/signals.md): the peer subscribed (`signals`), the highest `seq` the seat has pushed, and the
    /// highest it has acked. The seat holds un-acked signals and re-sends them (one-shot, at-least-once per subscribed client).
    sig_on: bool,
    sig_sent: u64,
    sig_acked: u64,
}

/// The numbers of a version 1 peer's cell tables: all the owner's. `spins` and `depth` say how the seat reads the peer's table.
#[derive(Clone, Copy)]
struct Table { slots: u64, key_cap: u32, val_cap: u32, spins: u64, depth: usize }

/// The owner's numbers for a version 2 link (graphlink docs/events-v2.md, section 3 and 8): no defaults.
#[derive(Clone, Copy)]
struct V2Decl { queue_bytes: usize, window: u64, reassembly_bytes: usize, stall_s: f64 }

/// A version 2 link, from the hello that settled on 2 until the link ends.
struct V2Run {
    owner: Owner,
    replica: Replica,
    /// what the peer's values were when the seat last looked: entity -> the props the peer named (a change here makes the entity dirty)
    snap: HashMap<String, Map<String, J>>,
    /// the revision of each entity the seat publishes: raised when its values change
    revs: HashMap<String, f64>,
    /// what the replica changed since the engine was last told
    changes: Vec<Change>,
    /// the number of the next round the seat commits (round 0 is the replay a peer gets when it joins)
    round: u64,
    /// the peer has been given everything the seat exports (`Owner::join`), once per link
    joined: bool,
}

/// The seat's graph as the link sees it: its own entities only (a node another namespace owns is not the seat's to publish: a replica of the peer's own node would go straight back to it).
struct SeatState<'a> { h: &'a Host, revs: &'a HashMap<String, f64> }
impl State for SeatState<'_> {
    fn entity(&self, eid: &str) -> Option<(f64, Map<String, J>)> {
        if foreign(eid) { return None; }
        self.h.entity_props(eid).map(|p| (self.revs.get(eid).copied().unwrap_or(1.0), p))
    }
    fn is_exported(&self, eid: &str) -> bool { !foreign(eid) && self.h.is_exported(eid) }
    fn exported_ids(&self) -> Vec<String> { self.h.exported_ids().into_iter().filter(|e| !foreign(e)).collect() }
}
fn foreign(eid: &str) -> bool { eid.split_once("::").map_or(false, |(ns, _)| ns != "membrane") }

/// The PATH of the programs the seat starts: the seat's own folder first (where `cargo install` or the dist folder puts the graphlink peers), then the PATH it was started with.
fn path_with_own_dir() -> Option<std::ffi::OsString> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let mut paths = vec![dir];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(paths).ok()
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
        if let Some(path) = path_with_own_dir() { cmd.env("PATH", path); }   // a peer installed next to the seat is named by its bare name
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
    /// this seat's namespace (the links say it) and the door secret's bits, kept for a peer the routes make later
    seat_ns: String,
    auth: Option<AuthBits>,
    /// the fact `routes`: where a namespace no peer owns is reached (through a router); a peer is made the first time the engine reads it
    routes: Vec<Route>,
    /// the namespaces a routed peer has already been made for, and the ones that failed (tried once, not every turn)
    routed: BTreeSet<String>,
    route_failed: HashSet<String>,
    /// the peers the `Peer:<name>` entities made (docs/graph-link.md, section 18: a peer is an entity): name -> (the number it was made as, the entry it was made from); the peers of the fact are not here
    managed: HashMap<String, (u64, J)>,
    /// the entries the seat could not make, so that one is not tried again every turn
    failed: HashMap<String, J>,
    next_gen: u64,
}

/// The door secret's pieces (the `PeerAuth` the caller hands `from_fact`), kept so a route can mint a peer's token the same way a declared peer's is.
#[derive(Clone)]
struct AuthBits { secret: Vec<u8>, dir: std::path::PathBuf, ttl: f64 }

/// One `routes` entry: where a namespace (a `prefix` no peer owns) is reached — a router the seat dials by starting a bridge that `seek`s it. Every number is the owner's; there are no defaults.
#[derive(Clone)]
struct Route {
    prefix: String,
    router: String,
    bridge: String,
    ttl: u32,
    ring: usize,
    slots: u64,
    key_cap: u64,
    val_cap: u64,
    spins: u64,
    depth: usize,
    wait: f64,
    max: u64,
    reset: f64,
    remote_token: Option<String>,
}

fn field(o: &Map<String, J>, name: &str, k: &str) -> Result<u64, String> {
    o.get(k).and_then(J::as_u64).filter(|n| *n > 0).ok_or_else(|| format!("peers: `{k}` of {name:?} must be a number above zero (the owner's number: there is no default)"))
}

/// `v2` of a peer: `{queue_bytes, window, reassembly_bytes, stall_s}`, every one the owner's number above zero (graphlink docs/events-v2.md, section 8).
fn v2_decl(o: &Map<String, J>, name: &str) -> Result<Option<V2Decl>, String> {
    let Some(v) = o.get("v2") else { return Ok(None) };
    let v = v.as_object().ok_or_else(|| format!("peers: `v2` of {name:?} must be {{queue_bytes, window, reassembly_bytes, stall_s}} (the owner's numbers for a version 2 link)"))?;
    let whole = |k: &str| v.get(k).and_then(J::as_u64).filter(|n| *n > 0).ok_or_else(|| format!("peers: `v2.{k}` of {name:?} must be a whole number above zero (the owner's number: there is no default)"));
    let stall_s = v.get("stall_s").and_then(J::as_f64).filter(|n| *n > 0.0 && n.is_finite()).ok_or_else(|| format!("peers: `v2.stall_s` of {name:?} must be a number of seconds above zero (the owner's number: there is no default)"))?;
    Ok(Some(V2Decl { queue_bytes: usize::try_from(whole("queue_bytes")?).map_err(|_| "peers: `v2.queue_bytes` is too big")?, window: whole("window")?, reassembly_bytes: usize::try_from(whole("reassembly_bytes")?).map_err(|_| "peers: `v2.reassembly_bytes` is too big")?, stall_s }))
}

/// the versions the seat offers in its hello: 2 only for a peer the owner declared `v2` numbers for
fn supports(v2: bool) -> Vec<u32> { if v2 { vec![VERSION, V2] } else { vec![VERSION] } }

fn epoch_now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// The fact `routes`: a list of `{prefix, router, bridge, ttl, ring_bytes, slots, key_cap, val_cap, spins, depth, restart_wait_s, max_restarts, reset_after_s, remote_token_file?}`. A `prefix`
/// (a namespace without `::`) names what a route reaches; the bridge (`bridge`) is started as `connect <router> --seek <prefix> --seek-ttl <ttl>` so the router fronts the namespace. Every number is the
/// owner's; there are no defaults, and a bad route stops the start and names what is wrong.
fn parse_routes(v: Option<&J>) -> Result<Vec<Route>, String> {
    let Some(v) = v else { return Ok(vec![]) };
    let arr = v.as_array().ok_or("routes: the fact must be a list of route objects")?;
    let mut out = vec![];
    for item in arr {
        let o = item.as_object().ok_or("routes: each route is an object")?;
        let text = |k: &str| o.get(k).and_then(J::as_str).filter(|s| !s.is_empty());
        let num = |k: &str| o.get(k).and_then(J::as_u64).filter(|n| *n > 0).ok_or_else(|| format!("routes: `{k}` of a route must be a number above zero (the owner's number: there is no default)"));
        let secs = |k: &str| o.get(k).and_then(J::as_f64).filter(|n| *n > 0.0 && n.is_finite()).ok_or_else(|| format!("routes: `{k}` of a route must be seconds above zero (the owner's number: there is no default)"));
        let prefix = text("prefix").ok_or("routes: a route needs `prefix` (a namespace)")?;
        if prefix.contains("::") { return Err(format!("routes: `prefix` {prefix:?} must be a namespace without `::`")); }
        let ttl = o.get("ttl").and_then(J::as_u64).filter(|n| *n > 0).ok_or("routes: a route needs `ttl` (the most hops the seek may take, above zero)")?;
        out.push(Route {
            prefix: prefix.to_string(),
            router: text("router").ok_or("routes: a route needs `router` (host:port)")?.to_string(),
            bridge: text("bridge").ok_or("routes: a route needs `bridge` (the graphlink-bridge program to run)")?.to_string(),
            ttl: u32::try_from(ttl).map_err(|_| "routes: `ttl` is too big")?,
            ring: num("ring_bytes")? as usize,
            slots: num("slots")?, key_cap: num("key_cap")?, val_cap: num("val_cap")?, spins: num("spins")?, depth: num("depth")? as usize,
            wait: secs("restart_wait_s")?,
            max: o.get("max_restarts").and_then(J::as_u64).ok_or("routes: a route needs `max_restarts` (a whole number; 0 means never start it again)")?,
            reset: secs("reset_after_s")?,
            remote_token: text("remote_token_file").map(str::to_string),
        });
    }
    Ok(out)
}

/// A region name for a routed peer: letters, digits, `-` and `_` only, short enough for `/gl-<name>-ctl` (at most 31 bytes), and unique among `taken`.
fn route_name(prefix: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let stem: String = { let s: String = prefix.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(18).collect(); if s.is_empty() { "route".to_string() } else { format!("r-{s}") } };
    let mut name = stem.clone(); let mut i = 2;
    while taken(&name) { name = format!("{stem}-{i}"); i += 1; }
    name
}

/// The `peers`-entry an operator would have written for a routed namespace, synthesized from a route: the bridge `connect`s to the router and `seek`s the namespace, and the peer's usual numbers come from the route.
fn route_entry(r: &Route, name: &str, epoch: u64, token_path: Option<&Path>) -> Map<String, J> {
    let mut argv: Vec<String> = vec![
        r.bridge.clone(), "connect".into(), r.router.clone(), "--seek".into(), r.prefix.clone(), "--seek-ttl".into(), r.ttl.to_string(),
        "--peer".into(), name.into(),
        "--slots".into(), r.slots.to_string(), "--key-cap".into(), r.key_cap.to_string(), "--val-cap".into(), r.val_cap.to_string(),
        "--epoch".into(), epoch.to_string(), "--spins".into(), r.spins.to_string(), "--depth".into(), r.depth.to_string(),
    ];
    if let Some(tp) = token_path { argv.push("--token-file".into()); argv.push(tp.display().to_string()); }
    if let Some(rt) = &r.remote_token { argv.push("--remote-token-file".into()); argv.push(rt.clone()); }
    argv.push("--die-with-parent".into());
    let mut run = Map::new();
    run.insert("argv".into(), json!(argv));
    run.insert("restart_wait_s".into(), json!(r.wait));
    run.insert("max_restarts".into(), json!(r.max));
    run.insert("reset_after_s".into(), json!(r.reset));
    let mut o = Map::new();
    o.insert("name".into(), json!(name));
    o.insert("ns".into(), json!(r.prefix));
    o.insert("ring_bytes".into(), json!(r.ring));
    o.insert("slots".into(), json!(r.slots));
    o.insert("key_cap".into(), json!(r.key_cap));
    o.insert("val_cap".into(), json!(r.val_cap));
    o.insert("spins".into(), json!(r.spins));
    o.insert("depth".into(), json!(r.depth));
    o.insert("run".into(), J::Object(run));
    o
}

/// One declared (or route-synthesized) peer entry into a `Peer`: the rings, the link, the optional cell table and token. Shared by the fact `peers` and the resolver that makes a routed peer at run time.
fn build_peer(seat_ns: &str, o: &Map<String, J>, auth: Option<&AuthBits>, now: f64, epoch: u64) -> Result<Peer, String> {
    let name = o.get("name").and_then(J::as_str).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).ok_or("peers: `name` of a peer must be letters, digits, `-` and `_`")?;
    if format!("/gl-{name}-ctl").len() > 31 { return Err(format!("peers: the name {name:?} is too long (a region name is at most 31 bytes: /gl-<name>-ctl)")); }
    let ring = field(o, name, "ring_bytes")? as usize;
    let v2 = v2_decl(o, name)?;
    // the numbers of a cell table: a peer with no `v2` is a version 1 peer and needs them; with `v2` they may be left out (a peer that speaks 2 needs no table) but not half given
    let table = if v2.is_some() && ["slots", "key_cap", "val_cap", "spins", "depth"].iter().all(|k| o.get(*k).is_none()) { None } else {
        let (slots, key_cap, val_cap) = (field(o, name, "slots")?, field(o, name, "key_cap")?, field(o, name, "val_cap")?);
        let (spins, depth) = (field(o, name, "spins")?, field(o, name, "depth")? as usize);
        Some(Table { slots, key_cap: u32::try_from(key_cap).map_err(|_| "peers: `key_cap` is too big")?, val_cap: u32::try_from(val_cap).map_err(|_| "peers: `val_cap` is too big")?, spins, depth })
    };
    let sup = Supervisor::from_decl(name, o)?;
    let declared_grants = match o.get("grants") {
        None => None,
        Some(g) => Some(g.as_array().filter(|a| a.iter().all(|x| x.as_str().map_or(false, |s| !s.is_empty()))).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>())
            .ok_or_else(|| format!("peers: `grants` of {name:?} must be a list of non-empty strings (entity-id prefixes; \"*\" is every prefix)"))?),
    };
    // with a door secret a peer's namespace is declared: the seat mints the peer's token with it (`ns` claim), and a hello must carry that token
    let declared = match auth {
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
    // the names are THIS seat's (the owner declared them for it, or a route named it): what a dead seat left behind under them is removed first
    for part in ["ctl", "sc"] { graphlink_shm::remove_region(&format!("/gl-{name}-{part}")).map_err(|e| format!("peers: {name}: {e}"))?; }
    let mut ctl = Shm::create(format!("/gl-{name}-ctl"), ring).map_err(|e| format!("peers: {name}: {e}"))?;
    // a peer with no `v2` is spoken to in version 1 as before: its cell table exists from now. A peer declared with `v2` gets one only if its hello settles on 1 (a v2 link makes no cell region)
    let cells = match (&v2, &table) {
        (None, Some(t)) => Some(Cells::create(format!("/gl-{name}-sc"), t.slots, t.key_cap, t.val_cap, epoch).map_err(|e| format!("peers: {name}: {e}"))?),
        _ => None,
    };
    let mut link = Link::new(Me { ns: seat_ns.into(), build: format!("cliffvm {}", env!("CARGO_PKG_VERSION")), epoch: epoch as f64, support: supports(v2.is_some()), initiator: true });
    ctl.send(&link.open()).map_err(|e| format!("peers: {name}: {e}"))?;
    Ok(Peer { name: name.to_string(), ctl: Some(ctl), ring, seat_ns: seat_ns.to_string(), sup, cells, table, v2, run2: None, clock0: Instant::now(), sent_now: 0, pending: HashMap::new(), reclaim: Reclaim::new(), subs: vec![], published: HashMap::new(), reader: None, asked: HashMap::new(), seen: HashMap::new(), told_down: HashSet::new(), reported: HashSet::new(), link, ns: None, gone: false, declared, secret: auth.map(|a| a.secret.clone()), declared_grants, grants: vec![], refused: false, waiting: HashMap::new(), next_wid: 1, sig_on: false, sig_sent: 0, sig_acked: 0 })
}

impl Peers {
    /// The fact `peers`: a list of `{name, ring_bytes, ...}`, each with an optional `grants` (a list of non-empty strings: entity-id prefixes the peer may write, `"*"` for every prefix; with a door secret it is minted into the peer's token as the `grants` claim, and a verified hello's claim reaches the write policy as the property `grants` of the `LinkWrite` question; no key, no claim, an empty list). Every number is the owner's; there are no defaults.
    /// - A version 1 peer (no `v2`): `slots, key_cap, val_cap` size the seat's cell table and `spins, depth` say how the seat reads the peer's; the seat makes `/gl-<name>-ctl` (the control rings) and `/gl-<name>-sc` (its cell table).
    /// - A peer with `v2: {queue_bytes, window, reassembly_bytes, stall_s}` is offered version 2 (events): `queue_bytes` is the most the transport may hold unsent before the seat stops encoding changes (they stay dirty and
    ///   are coalesced), `window` the most frames sent and not yet acknowledged, `reassembly_bytes` the most the seat holds of a value received in pieces, and `stall_s` how long (seconds) a reader's acknowledgements may stand
    ///   still before the link is dropped as `overloaded`. The table's five numbers may then be left out (a peer that speaks 2 needs none) but not half given; with them, a peer that speaks only 1 still gets a table.
    pub fn from_fact(seat_ns: &str, v: &J, auth: Option<crate::admin::PeerAuth>, routes: Option<&J>, now: f64) -> Result<Peers, String> {
        let auth = auth.map(|a| AuthBits { secret: a.secret, dir: a.dir, ttl: a.ttl });
        let routes = parse_routes(routes)?;
        let items = v.as_array().ok_or("peers: the fact must be a list of {name, ring_bytes, slots, key_cap, val_cap}")?;
        let mut list = vec![];
        for item in items {
            let o = item.as_object().ok_or("peers: each peer is an object {name, ring_bytes, slots, key_cap, val_cap}")?;
            let peer = build_peer(seat_ns, o, auth.as_ref(), now, epoch_now())?;
            let name = peer.name.clone();
            list.push(peer);
            if let Some(sup) = list.last_mut().and_then(|p| p.sup.as_mut()) { sup.start(&name); }
        }
        Ok(Peers { list, wanted: BTreeMap::new(), seat_ns: seat_ns.to_string(), auth, routes, routed: BTreeSet::new(), route_failed: HashSet::new(), managed: HashMap::new(), failed: HashMap::new(), next_gen: 0 })
    }

    /// A namespace the engine reads that no peer owns and a route covers: make the routed peer now and start its bridge (which dials the router and seeks the namespace). Once per namespace; a
    /// failure is reported once and not tried again every turn.
    fn route_new(&mut self) {
        let mut served: HashSet<String> = HashSet::new();
        served.insert("membrane".to_string());
        for p in &self.list { if let Some(ns) = p.declared.clone().or_else(|| p.ns.clone()) { served.insert(ns); } }
        served.extend(self.routed.iter().cloned());
        served.extend(self.route_failed.iter().cloned());
        let mut namespaces: BTreeSet<String> = BTreeSet::new();
        for eid in self.wanted.keys() { if let Some((ns, _)) = eid.split_once("::") { if !served.contains(ns) { namespaces.insert(ns.to_string()); } } }
        for ns in namespaces {
            let Some(route) = self.routes.iter().find(|r| r.prefix == ns).cloned() else { continue };
            let names: HashSet<String> = self.list.iter().map(|p| p.name.clone()).collect();
            let name = route_name(&ns, &|n| names.contains(n));
            let epoch = epoch_now();
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let token_path = self.auth.as_ref().map(|a| a.dir.join(format!("{name}.token")));
            let o = route_entry(&route, &name, epoch, token_path.as_deref());
            match build_peer(&self.seat_ns, &o, self.auth.as_ref(), now, epoch) {
                Ok(mut peer) => {
                    let pname = peer.name.clone();
                    if let Some(sup) = peer.sup.as_mut() { sup.start(&pname); }
                    self.list.push(peer);
                    self.routed.insert(ns);
                }
                Err(e) => { eprintln!("cliffvm: route {ns}: {e}"); self.route_failed.insert(ns); }
            }
        }
    }

    /// The names of the peers the driver holds, in the order they were made.
    pub fn names(&self) -> Vec<String> { self.list.iter().map(|p| p.name.clone()).collect() }
    /// The number a peer made from an entity was made as (a new number for a changed entry); `None` for a peer of the fact or no peer.
    pub fn generation(&self, name: &str) -> Option<u64> { self.managed.get(name).map(|m| m.0) }

    /// A peer is an entity: make the list agree with the `Peer:<name>` entities that have an `entry`. A new entry makes the peer, a changed one replaces it (the old program stops first), an
    /// entity that is gone stops the peer it made; an entry the seat cannot make is `refused` on the entity (once per entry). The peers of the fact are never touched.
    fn entities(&mut self, h: &Host) {
        let mut wanted: BTreeMap<String, (String, J)> = BTreeMap::new();
        for eid in h.eids_with_prefix("Peer:") {
            let n = eid["Peer:".len()..].to_string();
            if n.is_empty() || n.contains(':') { continue; }
            let entry = h.get(&eid, "entry");
            if !entry.is_null() { wanted.insert(n, (eid, entry)); }
        }
        let gone: Vec<String> = self.managed.keys().filter(|n| !wanted.contains_key(*n)).cloned().collect();
        for n in gone {
            if let Some(i) = self.list.iter().position(|p| p.name == n) { let mut p = self.list.remove(i); p.go(h); }
            self.managed.remove(&n);
        }
        self.failed.retain(|n, _| wanted.contains_key(n));
        for (n, (eid, entry)) in wanted {
            if self.managed.get(&n).map(|m| &m.1) == Some(&entry) || self.failed.get(&n) == Some(&entry) { continue; }
            let made = (|| -> Result<Peer, String> {
                let o = entry.as_object().ok_or_else(|| format!("peers: the `entry` of {eid} must be an object, one item of the fact peers"))?;
                if o.get("name").and_then(J::as_str) != Some(n.as_str()) { return Err(format!("peers: the `name` of the entry must be {n:?}, the name of {eid}")); }
                if self.list.iter().any(|p| p.name == n) && !self.managed.contains_key(&n) { return Err(format!("peers: {n:?} is a peer of the fact, it is not changed here")); }
                if let Some(i) = self.list.iter().position(|p| p.name == n) { let mut p = self.list.remove(i); p.go(h); }   // a changed entry: the old program stops first
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                build_peer(&self.seat_ns, o, self.auth.as_ref(), now, epoch_now())
            })();
            match made {
                Ok(mut peer) => {
                    if let Some(sup) = peer.sup.as_mut() { sup.start(&n); }
                    self.list.push(peer);
                    self.next_gen += 1;
                    self.managed.insert(n.clone(), (self.next_gen, entry));
                    self.failed.remove(&n);
                    if !h.get(&eid, "refused").is_null() { h.write(&eid, "refused", J::Null, "peers"); }
                }
                Err(e) => {
                    self.managed.remove(&n);
                    self.failed.insert(n.clone(), entry);
                    h.write(&eid, "refused", json!(e), "peers");
                }
            }
        }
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
        // a namespace the engine reads that no peer owns: make the routed peer for it now (the host resolver)
        self.entities(h);
        self.route_new();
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
            p.sent_now = 0;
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
            if !p.gone && p.run2.is_some() { p.publish_v2(h); }
            else if !p.gone && (!p.subs.is_empty() || p.holds_cells()) { p.publish(h); }
            if !p.gone && p.link.is_open() { p.ask(h, &self.wanted); if p.run2.is_some() { p.follow_v2(h); } else { p.follow(h); } }
            if !p.gone && p.link.is_open() { p.push_signals(h); }
            // a turn that took frames says what it has taken (the peer's window and its stalled-reader rule read `ack`). The LINK's own rule (`ack_due`: a non-empty frame taken beyond what this
            // side has carried as `ack`), not a `received && sent_now == 0` guess: a frame that arrived in a turn where this side ALSO published (its piggyback already carried an EARLIER ack) must
            // still be acknowledged, else that last frame sits un-acked -- and once both sides are idle it never clears and trips `stall_s` (the peer drops the link as `overloaded`).
            if !p.gone && p.run2.is_some() && p.link.ack_due() { if let Ok(f) = p.link.ack_frame() { p.say(&f); } }
        }
    }
}

impl Peer {
    fn say(&mut self, f: &graphlink_core::frame::Frame) { self.sent_now += 1; if let Some(c) = self.ctl.as_mut() { let _ = c.send(f); } }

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
        let mut link = Link::new(Me { ns: self.seat_ns.clone(), build: format!("cliffvm {}", env!("CARGO_PKG_VERSION")), epoch: epoch as f64, support: supports(self.v2.is_some()), initiator: true });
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
        self.run2 = None;
        self.refused = false;
        self.sig_on = false; self.sig_sent = 0; self.sig_acked = 0;   // the signal channel: the peer re-subscribes with its own `since` after the reconnect
        Ok(())
    }

    fn eid(&self) -> Option<String> { self.ns.as_ref().map(|n| format!("Vm:{n}")) }

    /// The SIGNAL channel, owner side (docs/signals.md): push one `signal` per uncovered-getter change the peer has not been sent
    /// yet, bounded per turn. The seat holds un-acked signals (`sig_acked` is how far the peer confirmed consuming them) and
    /// re-sends them on the next `signals` (one-shot, at-least-once per subscribed client).
    fn push_signals(&mut self, h: &Host) {
        if !self.sig_on || self.gone || !self.link.is_open() { return; }
        let rows = h.signals(self.sig_sent as i64);
        if rows.is_empty() { return; }
        let mut ops = vec![];
        for r in rows.iter().take(64) {
            let seq = r["seq"].as_u64().unwrap_or(0);
            ops.push(Op::Signal {
                seq: seq as f64,
                eid: r["eid"].as_str().unwrap_or("").to_string(),
                cls: r["cls"].as_str().unwrap_or("").to_string(),
                prop: r["prop"].as_str().unwrap_or("").to_string(),
                value: r["value"].clone(),
                by: r["by"].as_str().unwrap_or("").to_string(),
            });
            self.sig_sent = seq;
        }
        if let Ok(f) = self.link.send(ops) { self.say(&f); }
    }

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
                self.settle_version();
            }
            Event::Closed { .. } | Event::Failed { .. } => self.go(h),
            // a version 2 link has no subscription (the seat pushes everything its packs EXPORT); the `sub` of a peer is kept for the authored feed (`changes`) and for a version 1 link's cells
            Event::Op(Op::Sub { target, props, .. }) => {
                self.subs.retain(|(t, _)| *t != target);   // the same target again replaces the props it named
                self.subs.push((target, props));
            }
            Event::Op(Op::Unsub { target }) => { self.subs.retain(|(t, _)| *t != target) }
            // version 2: what the peer owns, as events (the replica keeps it; the engine is told in `follow`), and the peer's request to be sent what it has not got (a resync)
            Event::Op(op @ (Op::Val { .. } | Op::Chunk { .. } | Op::End { .. })) => { if let Some(r) = self.run2.as_mut() { let ch = r.replica.apply(&op); r.changes.extend(ch); } }
            Event::Op(Op::Resync { have }) => { if let Some(r) = self.run2.as_mut() { r.owner.resync(&have, &SeatState { h, revs: &r.revs }); } }
            Event::Op(Op::Wr { wid, id, prop, value }) => self.forwarded(h, wid, id, prop, value),
            // the peer's verdict of a write the seat sent it: a refusal is the writer's, as for any refused write
            Event::Op(Op::Res { wid, refused }) => { if let Some(by) = self.waiting.remove(&wid) { match refused { Some(why) => h.refuse(&by, if why.starts_with("refused") { why } else { format!("refused: {why}") }), None => h.answered(&by) } } }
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
            // the SIGNAL channel (docs/signals.md): the peer subscribes from a seq (0 to start, or its last ack on reconnect). The
            // seat pushes `signal` ops in `push_signals` and holds un-acked ones (one-shot, at-least-once per subscribed client).
            Event::Op(Op::Signals { since }) => { self.sig_on = true; self.sig_sent = since as u64; self.sig_acked = since as u64; }
            // the peer consumed every signal up to `seq`: the seat stops re-sending them
            Event::Op(Op::Ack { seq }) => { if seq as u64 > self.sig_acked { self.sig_acked = seq as u64; } }
            _ => {}
        }
    }

    /// What the engine reads of the peer's namespace. A version 1 link: a `sub` for each node (again when the props change), an `unsub` for a node nothing reads any more. A version 2 link has no
    /// subscription (the peer pushes every change of what it exports, into the replica): the engine is given what the replica holds of a node it begins to read, and told `Gone` for a node the
    /// peer's state, once whole, does not have.
    fn ask(&mut self, h: &Host, wanted: &BTreeMap<String, Vec<String>>) {
        let Some(ns) = self.ns.clone() else { return };
        let mine = |eid: &str| eid.split_once("::").map_or(false, |(n, _)| n == ns);
        if self.run2.is_some() {
            for (eid, props) in wanted.iter().filter(|(e, _)| mine(e)) {
                if self.asked.get(eid) == Some(props) { continue; }
                self.asked.insert(eid.clone(), props.clone());
                self.told_down.remove(eid);
                if let Some(r) = self.run2.as_ref() { if let Some(e) = r.replica.get(eid) {
                    let m: Map<String, J> = props.iter().filter_map(|k| e.props.get(k).map(|v| (k.clone(), v.clone()))).collect();
                    if !m.is_empty() { h.feed_val(eid, LinkVal::Props(m), e.r); }
                } }
            }
            let dropped: Vec<String> = self.asked.keys().filter(|e| !wanted.contains_key(*e)).cloned().collect();
            for eid in dropped { self.asked.remove(&eid); self.told_down.remove(&eid); }
            return;
        }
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
        let Some(t) = self.table else { return };
        let (spins, depth) = (t.spins, t.depth);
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
        let Some(cells) = self.cells.as_mut() else { return };
        if let Err(e) = self.reclaim.after(seen_removals, reader, cells, spins, depth) { if self.reported.insert("reclaim".into()) { eprintln!("cliffvm: peer {}: reclaiming slots: {e}", self.name); } }
    }

    /// The hello has settled: a peer declared with `v2` and a link that settled on 2 is a version 2 link (events, no cell region); one that settled on 1 gets its cell table now, if the owner declared
    /// the table's numbers (a peer that attaches the table before the hello cannot be declared `v2`: its table must exist at once, which is what a peer with no `v2` gets). A peer with no `v2` stays as it was.
    fn settle_version(&mut self) {
        let Some(d) = self.v2 else { return };
        if self.link.version() >= V2 {
            let limits = OwnerLimits { queue_bytes: d.queue_bytes, window: d.window, stall_s: d.stall_s, frame_limit: self.ctl.as_ref().map_or(0, |c| c.frame_limit()) };
            let now = self.clock0.elapsed().as_secs_f64();
            self.subs.clear();
            self.run2 = Some(V2Run { owner: Owner::new(limits, self.link.version(), now), replica: Replica::new(ReaderLimits { reassembly_bytes: d.reassembly_bytes }), snap: HashMap::new(), revs: HashMap::new(), changes: vec![], round: 1, joined: false });
            return;
        }
        self.run2 = None;
        if self.cells.is_some() { return; }
        let made = self.table.ok_or_else(|| format!("peers: {:?} speaks only version 1 and the fact names no cell table for it (slots, key_cap, val_cap, spins, depth)", self.name)).and_then(|t| {
            let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            graphlink_shm::remove_region(&format!("/gl-{}-sc", self.name))?;
            Cells::create(format!("/gl-{}-sc", self.name), t.slots, t.key_cap, t.val_cap, epoch).map_err(|e| format!("peers: {}: {e}", self.name))
        });
        match made {
            Ok(c) => self.cells = Some(c),
            Err(why) => {
                eprintln!("cliffvm: {why}");
                self.refused = true;
                if let Ok(f) = self.link.send(vec![Op::Bye { why: "refused: version".into() }]) { self.say(&f); if let Some(c) = self.ctl.as_mut() { c.flush(); } }
            }
        }
    }

    /// Version 2, the seat as the OWNER (graphlink docs/events-v2.md): the peer is given everything the seat's packs EXPORT (`Owner::join`), then every change of it, with no subscription. Each turn the
    /// exported entities whose props differ from what the seat last saw are dirty, and what changed in the turn is committed as one round (`Owner::commit`: its `val`s are followed by `end`); the frames
    /// go out while the transport's queue is under the owner's bound and the window of unacknowledged frames is not full (what does not go stays dirty and is read again at its turn); a reader whose
    /// `ack` stands still for the owner's time is dropped as `overloaded` (it reconnects and the values are replayed).
    fn publish_v2(&mut self, h: &Host) {
        let Some(mut r) = self.run2.take() else { return };
        let now = self.clock0.elapsed().as_secs_f64();
        if !r.joined { r.owner.join(&SeatState { h, revs: &r.revs }); r.joined = true; }
        let state = SeatState { h, revs: &r.revs };
        let ids = state.exported_ids();
        let listed: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut changed: Vec<(String, Option<Map<String, J>>)> = vec![];
        for eid in &ids {
            match h.entity_props(eid) {
                None => { if r.snap.contains_key(eid) { changed.push((eid.clone(), None)); } }
                Some(cur) => { if r.snap.get(eid) != Some(&cur) { changed.push((eid.clone(), Some(cur))); } }
            }
        }
        // what was seen before and is not listed now: retired (the peer is told it is gone), or only not exported any more / not loaded (the peer is told it is gone: it is not shown it)
        for eid in r.snap.keys().filter(|e| !listed.contains(e.as_str())) { changed.push((eid.clone(), None)); }
        for (eid, cur) in changed {
            match cur {
                None => { r.snap.remove(&eid); r.revs.remove(&eid); }
                Some(cur) => { let rev = r.revs.get(&eid).map_or(1.0, |x| x + 1.0); r.revs.insert(eid.clone(), rev); r.snap.insert(eid.clone(), cur); }
            }
            r.owner.changed(&eid);
        }
        let round = r.round;
        r.owner.commit(round);
        r.round += 1;
        let frames = r.owner.pump(&SeatState { h, revs: &r.revs }, &mut self.link, self.ctl.as_ref().map_or(0, |c| c.pending_bytes()), now);
        for f in frames { self.say(&f); }
        if let Some(f) = r.owner.check_stall(&mut self.link, now) {
            eprintln!("cliffvm: peer {}: its acknowledgements stopped for {} s (`v2.stall_s`): the link is dropped as overloaded", self.name, self.v2.map_or(0.0, |d| d.stall_s));
            self.say(&f);
            if let Some(c) = self.ctl.as_mut() { c.flush(); }
            self.go(h);
            return;
        }
        self.run2 = Some(r);
    }

    /// Version 2, the seat as the REPLICA: tell the engine what the peer's `val`s changed, for the nodes it reads (`feed_val`: a replica, never stored). A peer's entity that went away is `Gone` to the
    /// engine, and so is a node the engine reads that the peer's state, once whole (its first round ended), does not have.
    fn follow_v2(&mut self, h: &Host) {
        let Some(r) = self.run2.as_mut() else { return };
        for c in std::mem::take(&mut r.changes) {
            match c {
                Change::Value { eid, props } => {
                    let Some(asked) = self.asked.get(&eid) else { continue };
                    if let Some(e) = r.replica.get(&eid) {
                        let m: Map<String, J> = props.iter().filter(|k| asked.contains(k)).filter_map(|k| e.props.get(k).map(|v| (k.clone(), v.clone()))).collect();
                        self.told_down.remove(&eid);
                        if !m.is_empty() { h.feed_val(&eid, LinkVal::Props(m), e.r); }
                    }
                }
                Change::Gone { eid } => { if self.asked.contains_key(&eid) && self.told_down.insert(eid.clone()) { h.feed_val(&eid, LinkVal::Gone, 0.0); } }
                Change::Refused { eid, why } => { if self.asked.contains_key(&eid) && self.told_down.insert(eid.clone()) { h.feed_val(&eid, LinkVal::Refused(why), 0.0); } }
            }
        }
        let absent: Vec<String> = self.asked.keys().filter(|e| matches!(r.replica.read(e), Seen::Absent) && !self.told_down.contains(*e)).cloned().collect();
        for eid in absent { self.told_down.insert(eid.clone()); h.feed_val(&eid, LinkVal::Gone, 0.0); }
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
        let subs = std::mem::take(&mut self.subs);   // out of self for the turn: the index borrows them while the cells are written
        let index = SubIndex::new(&subs);
        for eid in &eids {
            // a node another namespace owns is not the seat's to publish (a replica of the peer's own node would go straight back to it)
            if eid.split_once("::").map_or(false, |(ns, _)| ns != "membrane") { continue; }
            let wanted = index.wanted(eid);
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
        let mut named: HashMap<String, Option<Vec<String>>> = HashMap::new();
        let mut stale: Vec<String> = vec![];
        for (k, (_, _, st)) in &self.published {
            if *st != CellState::Live { continue; }
            let Some((e, p)) = k.split_once('\u{1}') else { continue };
            let covered = index.covers(e);
            let there = *exists.entry(e.to_string()).or_insert_with(|| h.entity_props(e).is_some());
            let gone = !covered || !there || (!p.is_empty() && named.entry(e.to_string()).or_insert_with(|| index.wanted(e)).as_ref().map_or(false, |w| !w.iter().any(|x| x == p)));
            if gone { stale.push(k.clone()); }
        }
        drop(index);
        self.subs = subs;
        stale.sort();
        for k in stale { self.cell(&k, CellState::Gone, json!(null)); }
    }

    /// Cells that are still Live or waiting for a slot: they need a turn of `publish` even when the peer has no subscription left.
    fn holds_cells(&self) -> bool { !self.pending.is_empty() || self.published.values().any(|(_, _, st)| *st == CellState::Live) }

    /// One cell: written when its value or state differs from what is there, at the next revision. A value larger than a slot is the table's business (graphlink-shm stores it in more slots), so what is
    /// left to refuse is a key that cannot be named (a `Refused` cell that says why); a table with no room for it yet keeps the cell, and it is written once slots are freed.
    fn cell(&mut self, key: &str, state: CellState, value: J) {
        let (rev, same) = match self.published.get(key) { Some((r, v, st)) => (*r, *st == state && *v == value), None => (0.0, false) };
        if same { return; }
        let rev = rev + 1.0;
        let Some(cells) = self.cells.as_mut() else { return };
        let wrote = match state {
            CellState::Live => cells.put(key, rev, &value),
            CellState::Gone => cells.mark(key, rev, CellState::Gone, ""),
            CellState::Refused => cells.mark(key, rev, CellState::Refused, value.as_str().unwrap_or("")),
        };
        match wrote {
            Ok(()) => { self.published.insert(key.to_string(), (rev, value, state)); self.pending.remove(key); }
            Err(why) if state == CellState::Live && !why.starts_with("the table is full") => {
                // the value cannot be stored at all (the key is over its capacity): the cell says so, instead of keeping an old value. A table that is full is not this: room comes back (below)
                let reason = json!(why);
                // what is remembered is what was ASKED (a live value), so an unchanged value that does not fit is not written again every turn
                if self.cells.as_mut().map_or(false, |c| c.mark(key, rev, CellState::Refused, &why).is_ok()) { self.published.insert(key.to_string(), (rev, value, state)); self.pending.remove(key); }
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

#[cfg(test)]
mod routing_tests {
    use super::*;

    fn route_fact() -> J {
        json!([{ "prefix": "kitchen", "router": "127.0.0.1:9", "bridge": "graphlink-bridge", "ttl": 8,
                 "ring_bytes": 4096, "slots": 64, "key_cap": 128, "val_cap": 1024, "spins": 1000, "depth": 8,
                 "restart_wait_s": 1.0, "max_restarts": 0, "reset_after_s": 1.0 }])
    }

    #[test]
    fn a_route_becomes_a_peer_entry_that_seeks_the_router() {
        let routes = parse_routes(Some(&route_fact())).unwrap();
        let name = route_name("kitchen", &|_| false);
        let o = route_entry(&routes[0], &name, 7, Some(Path::new("/tmp/x.token")));
        let argv: Vec<&str> = o["run"]["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(argv.windows(2).any(|w| w[0] == "--seek" && w[1] == "kitchen"), "{argv:?}");
        assert!(argv.windows(2).any(|w| w[0] == "--seek-ttl" && w[1] == "8"), "{argv:?}");
        assert!(argv.windows(2).any(|w| w[0] == "--token-file" && w[1].ends_with("x.token")), "{argv:?}");
        assert!(argv.windows(2).any(|w| w[0] == "--remote-token-file") == false, "no remote token was given");
        assert_eq!(o["ns"], json!("kitchen"));
        assert_eq!(o["name"], json!(name));
    }

    #[test]
    fn a_route_missing_the_owners_numbers_is_an_error() {
        let bad = json!([{ "prefix": "k", "router": "h:1", "bridge": "b", "ttl": 8 }]);
        assert!(parse_routes(Some(&bad)).is_err(), "a route with no numbers must be refused");
        assert!(parse_routes(None).unwrap().is_empty());
    }

    #[test]
    fn route_names_fit_a_region_and_do_not_collide() {
        for prefix in ["kitchen", "averyveryverylongnamespacename", "x"] {
            let n = route_name(prefix, &|_| false);
            assert!(format!("/gl-{n}-ctl").len() <= 31, "{n}");
        }
        assert_eq!(route_name("kitchen", &|n| n == "r-kitchen"), "r-kitchen-2");
    }

    #[test]
    fn a_wanted_foreign_namespace_with_a_route_makes_a_peer_once() {
        // `true` stands in for the bridge: the point here is that the peer is made (rings, link, a supervised process), not the wire
        let routes = json!([{ "prefix": "routedx", "router": "127.0.0.1:9", "bridge": "true", "ttl": 4,
                              "ring_bytes": 4096, "slots": 8, "key_cap": 64, "val_cap": 64, "spins": 10, "depth": 4,
                              "restart_wait_s": 1.0, "max_restarts": 0, "reset_after_s": 1.0 }]);
        let mut peers = Peers::from_fact("membrane", &json!([]), None, Some(&routes), 0.0).unwrap();
        assert!(peers.list.is_empty(), "no peer is made until something reads the namespace");
        peers.wanted.insert("routedx::Thing:1".into(), vec!["p".into()]);
        peers.route_new();
        assert_eq!(peers.list.len(), 1, "a wanted namespace with a route gets a peer");
        assert!(peers.routed.contains("routedx"));
        peers.route_new();
        assert_eq!(peers.list.len(), 1, "a second turn does not make another peer for the same namespace");
    }
}
