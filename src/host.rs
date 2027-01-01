//! THE HOST LOOP, in Rust (docs/cliffvm.md): the minimum of membrane/fields_live.py that a process with no Python needs.
//! It owns the engine (Core + Fields), one SQLite connection for the entity rows and the journal, and the door's inbound
//! requests. What it does, in the order fields_live does it:
//!   - hears OUTSIDE writes (the door's requests, the boot's facts, a person's write) and gives them to the engine;
//!   - drains the engine's output (`Fields::out`) and applies every write to the store with the writer stamped as
//!     fields_live.stamp_writer / stamp_born_writer do: `trigger:field:<setter>` for the engine's own writes (replay
//!     re-derives them);
//!   - runs the clock (`Fields::tick`) and settles what the drivers' threads finished (queries, files, commands);
//!   - keeps the JOURNAL of the outside writes only. Replay = apply the journal to a fresh engine: the engine writes are
//!     computed again, never read from the journal.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value as J};

use crate::fields::Fields;
use crate::plan::Engine;
use crate::vm::{Core, Host as EngineHost, Write};

/// The size the write-ahead log may reach before a tick truncates it (a threshold, flagged for the operator: SQLite resets the log at about 4 MB but never shrinks the file, and a reader holding a snapshot stops the reset).
/// The owner's size at which the write-ahead log is folded back (the fact `wal_limit_bytes`); 0 = no limit (never folded by size).
static WAL_LIMIT_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn set_wal_limit_bytes(n: u64) { WAL_LIMIT_BYTES.store(n, std::sync::atomic::Ordering::SeqCst); }
pub const WRITER: &str = "trigger:field:";
/// the collection (table `c_field`) of the entity rows: k = eid, body = {cls, props, writers}
pub const ROWS: &str = "c_field";

/// The first key past everything that starts with `prefix` (its last char one up: `A:1:` -> `A:1;`), so `k >= prefix AND k < prefix_end(prefix)` is the prefix as a RANGE of the
/// primary key (a `substr` test of every row reads the whole table: the seat that froze on a 1.4 GB store, #1143).
pub fn prefix_end(prefix: &str) -> String {
    let mut s = prefix.to_string();
    if let Some(c) = s.pop().and_then(|c| char::from_u32(c as u32 + 1)) { s.push(c); }
    s
}
/// The delete of a retired entity from a table keyed by `k`: the entity's own key and everything under `<eid>:` (?1 = the eid, ?2 = `<eid>:`, ?3 = `prefix_end(?2)`).
pub fn retire_delete_sql(table: &str) -> String { format!("DELETE FROM {table} WHERE k = ?1 OR (k >= ?2 AND k < ?3)") }
/// The delete of a retired namespace: every key under the prefix (?1 = the prefix, ?2 = `prefix_end(?1)`).
pub fn namespace_delete_sql(table: &str) -> String { format!("DELETE FROM {table} WHERE k >= ?1 AND k < ?2") }
/// the journal's collection (table `c_journal`): k = sequence number, body = a line
pub const JOURNAL: &str = "c_journal";
/// the vector store's table (vecstore.rs): eid -> class and the f16 bytes (little endian). Not an entity row; the memory policy never touches it.
pub const VECTORS: &str = "c_vectors";
/// a journalled line longer than this (bytes of its JSON) is kept in RAM without its value (see `journal_push`); a threshold flagged for the operator
/// The owner's size above which the in-memory copy of a journal line names its size instead of holding the value (the fact `journal_ram_max_bytes`); 0 = no limit.
static JOURNAL_RAM_MAX_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub fn set_journal_ram_max_bytes(n: usize) { JOURNAL_RAM_MAX_BYTES.store(n, std::sync::atomic::Ordering::SeqCst); }
/// the writer of what the door pushes in (a request) and of what the boot tells (facts, started)
pub const DOOR_WRITER: &str = "host:door";
pub const BOOT_WRITER: &str = "host:boot";
/// A Pack entity (docs/cliffvm.md, "Pack entities"): `Pack:<name>`, its c1f in `text`; the host mirrors the outcome back as derived writes
pub const PACK_PREFIX: &str = "Pack:";
pub const PACK_CLASS: &str = "Pack";
pub const PACK_WRITER: &str = "pack";
/// For each write of a batch that `counts`: is it the LAST one of its (eid, prop) among those that count? (the "last value of each property in the round" a reaction reports).
/// One pass over the batch. (It was a scan of every later write per write: a batch of a rebuild's size, 100,000 writes, cost minutes, and a model's write in it waited for them.)
pub fn last_of_each(out: &[J], counts: impl Fn(&J) -> bool) -> Vec<bool> {
    let mut keep = vec![false; out.len()];
    let mut last: std::collections::HashMap<(&J, &J), usize> = std::collections::HashMap::new();   // (eid, prop) -> the index of its last counting write
    for (i, w) in out.iter().enumerate() {
        if counts(w) { last.insert((&w["eid"], &w["prop"]), i); }
    }
    for (i, w) in out.iter().enumerate() {
        if counts(w) { keep[i] = last.get(&(&w["eid"], &w["prop"])) == Some(&i); }
    }
    keep
}

/// The pack the host itself marks privileged (packs/boot.c1f): the root of trust.

/// The store writer for an engine write (fields_live.stamp_writer): derived.
pub fn stamp_writer(engine_writer: &str) -> String {
    let w = engine_writer.trim_start_matches("field:");
    format!("{WRITER}{w}")
}

/// The stamp of a derived write to an entity of a MAPPED class: OUTSIDE, so it is journalled (a replay of the journal alone, with no drivers, must restore the vectors a rule made from a
/// receipt; the receipt is not journalled). An already outside stamp stays as it is.
fn mapped_stamp(stamp: &str) -> String { if is_outside(stamp) { stamp.to_string() } else { format!("host:mapped:{}", stamp.trim_start_matches(WRITER)) } }

/// The store stamp of what a setter wrote while triggered by a VIRTUAL entity: OUTSIDE (journalled), since the trigger is not in the journal and a replay could not
/// derive the write again (`host:` stamps).
pub fn stamp_virtual_writer(engine_writer: &str) -> String { format!("host:virtual:{}", engine_writer.trim_start_matches("field:")) }

/// The stamp of a driver's RECEIPT (`<verb>_result`, `<verb>_rc` written by the engine when an effect finished): an OUTSIDE write, so the journal keeps it with its time (an effect's answer is an
/// observation the engine cannot derive again, and a replay runs no effects). `driver:refused` (the engine's own refusal of the write) stays a derived write: a replay refuses it again.
pub fn stamp_driver_writer(engine_writer: &str) -> Option<String> {
    let w = engine_writer.trim_start_matches("field:");
    let verb = w.strip_prefix("driver:")?;
    crate::drivers::VERBS.iter().any(|(_, v)| *v == verb).then(|| format!("host:{w}"))
}

/// The writer for an entity the engine created (fields_live.stamp_born_writer).
pub fn stamp_born_writer(_cls: &str) -> String { format!("{WRITER}create") }

/// The class an eid names: after a `namespace::`, up to the next colon (`membrane::Chat:main` is `Chat`).
pub fn class_of_eid(eid: &str) -> String { crate::vm::class_of_eid(eid) }

/// The seat's own namespace for the graph link.
pub const SEAT_NS: &str = "membrane";
/// THE ENGINE'S OWN VOCABULARY (docs/field-as-derivation.md, the full rewrite): the property names the ENGINE provides for its
/// driver/host/derived outputs over ports. Registered at open, BEFORE packs load, so a pack whose getters read one is not refused by
/// the closure. (Driver writes are routed to `engine_values`, not entity data cells.)
pub const ENGINE_VOCAB: &[&str] = &[
    "started", "run_result", "run_rc", "running", "stdout", "stderr", "rc", "id", "timeout_s", "finished",
    "path", "seen", "content", "request_result", "open_result", "head", "v", "word", "sentence", "identifier", "number", "url", "start", "end", "of", "name",
    // semtext engine (a port): `text` is its INPUT; spans/words/sentences are its OUTPUTS
    "text", "sentences", "words", "identifiers", "count",
    // other engine ports: the edit driver, the llm driver, the boot plan / timer, the sql store
    "state", "base_mtime", "landed", "new", "old", "armed_ts", "cloud_models", "seat_default", "about", "model", "prompt", "reasoning", "system", "counted",
    // the door / link / http drivers (their inputs/outputs): the request, the http listener, the vm/peer, cron, sql source
    "method", "headers", "body", "query", "peer", "sub", "authed", "claims", "override", "page_cookie", "page_hold",
    "listen_rc", "listen_result", "link", "heard", "talk", "page_hidden", "was_hidden", "grants", "late", "mode",
    "facts", "minds", "seat_project", "seat_stt", "ui_dir", "default_port", "seat_aliases", "seat_blurp", "seat_voice_out", "seat_named", "app_dirs", "build_id",
    // the launcher's boot facts (link/embed/backend) — engine-provided like every fact
    "link_hold_s", "link_lease_hidden_s", "link_lease_s", "link_max_frame", "link_max_links", "link_max_subs", "link_max_value", "link_window", "peer_writes", "peers", "embed_model", "seat_backend",
    // the door's family-interface vocabulary (the router reads every family's getters even when a family pack is not loaded) and the
    // remaining pack/driver state the shipped packs read
    "verify_result",
    "o_decisions", "o_fieldvm", "o_link", "o_models", "o_self", "o_session", "o_settings", "o_state", "o_tools", "o_voice",
    "r_decisions", "r_fieldvm", "r_link", "r_models", "r_self", "r_session", "r_settings", "r_state", "r_tools", "r_voice",
    "m_decisions", "m_fieldvm", "m_link", "m_models", "m_self", "m_session", "m_settings", "m_state", "m_tools", "m_voice",
    "mentioned_in", "ask_job", "ask_rr", "assoc_source", "mentions", "skey", "ent_weight", "entity_votes", "ml_weight", "movelog_votes", "recall_on", "related_n", "armed", "layer",
    "chat", "header_dial", "ns", "file",
];
/// How many lazy rows the warm boot loads in the background (the boot fact `warm_rows`); unset, all of them.
pub const DEFAULT_WARM_ROWS: usize = usize::MAX;
/// One slice of the warm boot loads at most this many rows and stops after this long (flagged for the operator: the loop must answer the door between slices).
pub const WARM_SLICE_ROWS: usize = 64;
pub const WARM_SLICE_MS: u64 = 20;

/// What a restore takes back of a stored row: its properties without the ones a GETTER wrote (the rebuild computes them again from the restored inputs, so a getter that
/// changed since the row was stored shows its new value).
fn restore_props(row: &J) -> Map<String, J> {
    let writers = row["writers"].as_object().cloned().unwrap_or_default();
    row["props"].as_object().cloned().unwrap_or_default().into_iter().filter(|(k, _)| !writers.get(k).and_then(|w| w.as_str()).map_or(false, is_getter_write)).collect()
}

/// The engine's loader of one stored row (`Fields::ensure`): the store's row of `eid`, as a restore would bring it.
fn stored_loader(db: Arc<Mutex<Connection>>) -> crate::vm::Loader {
    Box::new(move |eid: &str| {
        let db = db.lock().unwrap_or_else(|e| e.into_inner());
        let (body, updated): (String, f64) = db.query_row(&format!("SELECT body, updated FROM {ROWS} WHERE k = ?"), params![eid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()?;
        let row: J = serde_json::from_str(&body).ok()?;
        Some(crate::vm::StoredRow { cls: row["cls"].as_str().unwrap_or("").to_string(), props: row["props"].as_object().cloned().unwrap_or_default(), updated, born_by: row["born_by"].as_str().map(String::from), changed: row["changed"].as_object().cloned().unwrap_or_default() })   // a getter's stored value too: the read is right away
    })
}

/// A store stamp of a value the engine computes again from its inputs (a getter's, a rebuild's).
pub fn is_getter_write(stamp: &str) -> bool { stamp.starts_with("trigger:field:getter:") || stamp == "trigger:field:rebuild" }

/// An outside write is anything the engine can not re-derive.
pub fn is_outside(stamp: &str) -> bool { !stamp.starts_with(WRITER) }

/// One line of the journal.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// `by`: the cause of the birth (`born_by`), written only for a birth the engine made but a replay cannot recompute (a virtual trigger's); an older journal has none: no cause.
    Born { ts: f64, writer: String, eid: String, cls: String, props: Map<String, J>, by: Option<String> },
    Write { ts: f64, writer: String, eid: String, prop: String, new: J },
}

impl Line {
    pub fn writer(&self) -> &str { match self { Line::Born { writer, .. } | Line::Write { writer, .. } => writer } }
    pub fn to_json(&self) -> J {
        match self {
            Line::Born { ts, writer, eid, cls, props, by } => { let mut o = json!({"op": "born", "ts": ts, "writer": writer, "eid": eid, "cls": cls, "props": props}); if let Some(b) = by { o["by"] = json!(b); } o }
            Line::Write { ts, writer, eid, prop, new } => json!({"op": "write", "ts": ts, "writer": writer, "eid": eid, "prop": prop, "new": new}),
        }
    }
    pub fn from_json(j: &J) -> Result<Line, String> {
        let s = |k: &str| j.get(k).and_then(|v| v.as_str()).map(String::from).ok_or_else(|| format!("journal line: no {k}"));
        let ts = j.get("ts").and_then(|v| v.as_f64()).unwrap_or(0.0);
        match j.get("op").and_then(|v| v.as_str()) {
            Some("born") => Ok(Line::Born { ts, writer: s("writer")?, eid: s("eid")?, cls: s("cls")?, props: j.get("props").and_then(|p| p.as_object()).cloned().unwrap_or_default(), by: j.get("by").and_then(|b| b.as_str()).map(String::from) }),
            Some("write") => Ok(Line::Write { ts, writer: s("writer")?, eid: s("eid")?, prop: s("prop")?, new: j.get("new").cloned().unwrap_or(J::Null) }),
            other => Err(format!("journal line: unknown op {other:?}")),
        }
    }
}

/// The engine's host callbacks: the pack classes bind by class, so none of the Python seat's lookups exist here.
pub struct NullHost;
impl EngineHost for NullHost {
    fn resolve(&self, _: &str) -> Option<String> { None }
    fn resolve_exact(&self, _: &str) -> Option<String> { None }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}

pub fn system_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub struct Options {
    /// the SQLite file of the rows and the journal; None = in memory (nothing for the drivers to read)
    pub store: Option<String>,
    /// attach the drivers (the door, files, commands, `sql(...)`): off for a replay, which must not redo effects
    pub effects: bool,
    pub clock: Box<dyn Fn() -> f64 + Send + Sync>,
    /// the barest seat: the door verifies nothing (operator decision); `bind` is the address a listen binds (default 127.0.0.1)
    pub plain: bool,
    pub bind: Option<String>,
    /// THE DERIVATION MODE (docs/field-as-derivation.md): only `Pack` entities persist; every other entity lives in memory and is
    /// re-derived from packs + real objects. Off by default while the packs and sources migrate; the boot fact `field_derivation` turns it on.
    pub derivation: bool,
}

impl Options {
    pub fn new(store: Option<String>) -> Options { Options { store, effects: true, clock: Box::new(system_now), plain: false, bind: None, derivation: false } }
}

/// What `load_app` loaded: the pack names in load order, and the messages for what could not load.
#[derive(Debug, Default)]
pub struct Loaded { pub names: Vec<String>, pub msgs: Vec<String> }

pub struct Host {
    eng: Mutex<Engine>,
    db: Arc<Mutex<Connection>>,
    journal: Mutex<Vec<Line>>,
    /// the key of the NEXT stored journal line: continues from the highest stored key at open (the in-memory `journal` holds this run's lines only), so a restart appends and never replaces
    journal_next: std::sync::atomic::AtomicU64,
    /// the model calls the engine queued (`Fields.calls`) that `pump` turns into `LlmCall:<n>` entities, and the next number
    llm_calls: Mutex<Vec<J>>,
    llm_next: std::sync::atomic::AtomicU64,
    /// the writes to another namespace's entities, taken from the engine and not yet handed to the owner's link, and the counter that names them
    fwd_q: Mutex<Vec<(String, String, J, String)>>,
    fwd_next: std::sync::atomic::AtomicU64,
    /// the foreign entities whose read was refused because no link is up to their namespace (so each is told once)
    refused_reads: Mutex<std::collections::HashSet<String>>,
    /// when each read of another namespace was first seen pending
    pending_since: Mutex<std::collections::HashMap<(String, String), std::time::Instant>>,
    /// the writes for the peers' drivers (a page's stay on its link's row for now)
    peer_out: Mutex<Vec<(String, String, J, String)>>,
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
    /// THE DERIVATION MODE (docs/field-as-derivation.md): only `Pack` entities persist; everything else is memory-only
    derivation: bool,
    /// WHERE MODEL PACKS LIVE AS FILES (docs/field-as-derivation.md, "Storage"): `<store dir>/packs`; a `Pack:<name>.text` write mirrors to `<pack_dir>/<name>.c1f` and a boot under
    /// derivation loads those files (the shipped packs still come from `--root`). None when the store is in memory.
    pack_dir: Option<std::path::PathBuf>,
    waiter: Option<crate::store::Waiter>,
    /// the last refusal of a Pack entity's text (parse, stale setter, PACK line, import clash): name -> message
    refusals: Mutex<std::collections::BTreeMap<String, String>>,
    packs_dirty: AtomicBool,
    /// the packs whose `text` was written: `refresh_packs` shows their `py` again
    py_dirty: Mutex<std::collections::HashSet<String>>,
    /// how many times `entity_props` ran
    props_reads: std::sync::atomic::AtomicU64,
    /// the store's write-ahead log file (None in memory): folded back and truncated by `tick` once it is over WAL_LIMIT_BYTES
    wal: Option<std::path::PathBuf>,
    /// how many transactions are open (a nested `txn` joins the outer one) and how many commits the store has had (see `store_commits`)
    depth: std::sync::atomic::AtomicUsize,
    commits: std::sync::atomic::AtomicUsize,
    /// the rows a transaction has read or changed (eid -> row), parsed once; written back, the changed ones, when the outermost transaction ends
    pending: Mutex<Option<std::collections::HashMap<String, Pending>>>,
    /// whether the open transaction has executed a statement (an empty one is rolled back, not counted)
    wrote: AtomicBool,
    /// the time of the OUTSIDE write whose round is being applied (f64 bits; 0 = none): what that round's derived writes are stamped with, so a replay (the journal's time) ends with the same `updated`
    round_ts: std::sync::atomic::AtomicU64,
    /// the warm boot: how many lazy rows to load in the background (newest `updated` first) and the ones still waiting (docs/cliffvm.md)
    warm_rows: std::sync::atomic::AtomicUsize,
    warm: Mutex<std::collections::VecDeque<String>>,
    /// the memory policy (`evict_under_pressure`): its config (the boot facts) and the injected reading (tests)
    memory: Mutex<MemoryConfig>,
    rss_reading: Mutex<Option<RssReading>>,
    relief: Mutex<Option<Relief>>,
}

/// The memory policy's configuration: the boot facts `memory_budget_mb`, `unload_soft`, `unload_hard`, `unload_batch` (none of them has a default number).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryConfig { pub budget_mb: Option<u64>, pub soft: Option<f64>, pub hard: Option<f64>, pub batch: Option<u64> }
impl MemoryConfig {
    /// The launcher's default (operator 2026-11-14): a fact left unnamed gets the default, a named one is kept. The budget is 10% of `total_bytes` (MB, rounded down), the
    /// hard line 90% of the budget, the batch 200; no soft line. With the machine's memory unknown (`None`) nothing is added, so nothing is evicted, as before.
    pub fn with_defaults(mut self, total_bytes: Option<u64>) -> MemoryConfig {
        let Some(total) = total_bytes else { return self };
        if self.budget_mb.is_none() { self.budget_mb = Some(total / 10 / (1 << 20)); }
        if self.hard.is_none() { self.hard = Some(0.9); }
        if self.batch.is_none() { self.batch = Some(200); }
        self
    }
}
/// The machine's physical memory in bytes (the container's limit when a cgroup sets a lower one): `hw.memsize` on macOS, `sysconf` on Linux; None when unreadable.
#[cfg(target_os = "macos")]
pub fn physical_memory_bytes() -> Option<u64> {
    let mut v: u64 = 0; let mut n = std::mem::size_of::<u64>();
    let name = std::ffi::CString::new("hw.memsize").ok()?;
    let rc = unsafe { libc::sysctlbyname(name.as_ptr(), &mut v as *mut u64 as *mut libc::c_void, &mut n, std::ptr::null_mut(), 0) };
    (rc == 0 && v > 0).then_some(v)
}
#[cfg(target_os = "linux")]
pub fn physical_memory_bytes() -> Option<u64> {
    let (pages, page) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    let total = (pages > 0 && page > 0).then(|| pages as u64 * page as u64)?;
    // a container's limit (cgroup v2, then v1) when it is lower than the machine's
    let limit = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"].iter()
        .filter_map(|p| std::fs::read_to_string(p).ok()).filter_map(|t| t.trim().parse::<u64>().ok()).filter(|n| *n > 0).min();
    Some(limit.map_or(total, |l| l.min(total)))
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn physical_memory_bytes() -> Option<u64> { None }
/// A resident-size reading in bytes (None: unreadable): the real one is `process_rss`; a test injects its own.
pub type RssReading = Box<dyn Fn() -> Option<u64> + Send + Sync>;
/// What an eviction pass does with the memory it freed: by default `give_back_freed_pages` (a test counts the calls).
pub type Relief = Box<dyn Fn() + Send + Sync>;

/// THE SIZE THE MEMORY POLICY JUDGES (#1143, Memo 2026-11-29): the LIVE bytes the counting allocator knows (what the process holds), and only where none is installed the physical footprint (`process_rss`),
/// which also counts the pages the allocator has freed and kept. A process that held 0.3 GB of data but kept 3 GB of freed pages sat over its line for ever and evicted and reloaded without end.
pub fn pressure_bytes(live: Option<u64>, footprint: Option<u64>) -> Option<u64> { live.or(footprint) }

/// The live bytes now, when the counting allocator is installed (`live-bytes`, on in the app).
pub fn live_bytes() -> Option<u64> {
    #[cfg(feature = "live-bytes")]
    { crate::alloc_stats::live_if_counting() }
    #[cfg(not(feature = "live-bytes"))]
    { None }
}

/// Give the pages the allocator has freed back to the system: macOS `malloc_zone_pressure_relief` (every zone, no goal), glibc `malloc_trim`. What an eviction pass frees is otherwise kept by the allocator and
/// counted in the footprint. Nothing to do where neither exists.
pub fn give_back_freed_pages() {
    #[cfg(target_os = "macos")]
    unsafe {
        extern "C" { fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: libc::size_t) -> libc::size_t; }
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe { libc::malloc_trim(0); }
}

struct Pending { row: Option<(String, Map<String, J>, Map<String, J>)>, dirty: bool, updated: f64, by: Option<String>, changed: Map<String, J> }

/// Holds the round's time for the length of an outside write; the previous one comes back when it ends.
struct RoundTs<'a> { h: &'a Host, prev: u64 }
impl Drop for RoundTs<'_> { fn drop(&mut self) { self.h.round_ts.store(self.prev, Ordering::SeqCst); } }

/// An open transaction of the store: everything the host writes while it lives is ONE commit (one sync), the rows it changed written once each.
pub struct Txn<'a> { h: &'a Host }
impl Drop for Txn<'_> { fn drop(&mut self) { self.h.end_txn(); } }

fn dbe(e: rusqlite::Error) -> String { e.to_string() }

/// The ids a live VIRTUAL entity holds as `{"$ref": id}` values (anywhere in its properties).
fn held_by_virtual(core: &Core, f: &Fields) -> std::collections::HashSet<String> {
    fn walk(v: &J, out: &mut std::collections::HashSet<String>) {
        match v {
            J::Object(m) => { if let Some(J::String(r)) = m.get("$ref") { out.insert(r.clone()); } for x in m.values() { walk(x, out); } }
            J::Array(a) => for x in a { walk(x, out); },
            _ => {}
        }
    }
    let mut out = std::collections::HashSet::new();
    for e in core.docs.values().filter(|e| f.storage_of(&e.cls) == crate::fields::Storage::Virtual) { for v in e.props.values() { walk(v, &mut out); } }
    out
}

/// The memory this process HOLDS, in bytes (what the memory policy compares with its budget): `/proc/self/statm` resident pages on Linux; on macOS the PHYSICAL FOOTPRINT
/// (`proc_pid_rusage`, `ri_phys_footprint`: what Activity Monitor and `footprint` call memory), not the resident size, which still counts the freed memory the allocator has not
/// handed back (Memo, 2026-11-27: resident 5.1 GB, footprint 614 MB; the policy read the resident size and evicted for ever). The resident size is the fallback when the footprint
/// cannot be read; None elsewhere or when unreadable.
#[cfg(target_os = "linux")]
pub fn process_rss() -> Option<u64> {
    let t = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = t.split_whitespace().nth(1)?.parse().ok()?;
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page > 0).then(|| pages * page as u64)
}
#[cfg(target_os = "macos")]
#[allow(deprecated)]
pub fn process_rss() -> Option<u64> {
    unsafe {
        let mut ri: libc::rusage_info_v2 = std::mem::zeroed();
        if libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, &mut ri as *mut _ as *mut libc::rusage_info_t) == 0 && ri.ri_phys_footprint > 0 { return Some(ri.ri_phys_footprint); }
        let mut info: libc::mach_task_basic_info = std::mem::zeroed();
        let mut count = (std::mem::size_of::<libc::mach_task_basic_info>() / std::mem::size_of::<libc::natural_t>()) as libc::mach_msg_type_number_t;
        let rc = libc::task_info(libc::mach_task_self(), libc::MACH_TASK_BASIC_INFO as libc::task_flavor_t, &mut info as *mut _ as libc::task_info_t, &mut count);
        (rc == 0).then(|| info.resident_size)
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_rss() -> Option<u64> { None }

/// The shape of `c_field` (docs/cliffvm.md, "Storage modes"): next to `k` and `body`, the entity's own class (`cls`, indexed: the restore loads the RESIDENT classes by it)
/// and `updated`, the epoch time of its last write (indexed: the warm boot loads the newest first). A store of an older shape gets the columns added; `cls` is filled
/// from the body, and `updated` from the journal's last line about each entity (0 for an entity the journal never names: only outside writes are journalled).
/// Idempotent: the journal backfill runs only when the `updated` column is added, never over what later runs stamped.
fn migrate(db: &Connection) -> Result<(), String> {
    let cols: Vec<String> = db.prepare("SELECT name FROM pragma_table_info('c_field')").map_err(dbe)?.query_map([], |r| r.get(0)).map_err(dbe)?.filter_map(|r| r.ok()).collect();
    let had_updated = cols.iter().any(|c| c == "updated");
    if !cols.iter().any(|c| c == "cls") { db.execute_batch("ALTER TABLE c_field ADD COLUMN cls TEXT").map_err(dbe)?; }
    if !had_updated { db.execute_batch("ALTER TABLE c_field ADD COLUMN updated REAL NOT NULL DEFAULT 0").map_err(dbe)?; }
    db.execute_batch("CREATE INDEX IF NOT EXISTS c_field_cls ON c_field(cls, k); CREATE INDEX IF NOT EXISTS c_field_updated ON c_field(updated, k)").map_err(dbe)?;
    db.execute_batch("UPDATE c_field SET cls = json_extract(body, '$.cls') WHERE cls IS NULL").map_err(dbe)?;
    if !had_updated {
        let mut last: std::collections::HashMap<String, f64> = Default::default();
        {
            let mut st = db.prepare(&format!("SELECT body FROM {JOURNAL} ORDER BY k")).map_err(dbe)?;
            for b in st.query_map([], |r| r.get::<_, String>(0)).map_err(dbe)?.filter_map(|r| r.ok()) {
                if let Ok(j) = serde_json::from_str::<J>(&b) {
                    if let (Some(e), Some(ts)) = (j.get("eid").and_then(|e| e.as_str()), j.get("ts").and_then(|t| t.as_f64())) { let m = last.entry(e.to_string()).or_insert(ts); if ts > *m { *m = ts; } }
                }
            }
        }
        db.execute_batch("BEGIN").map_err(dbe)?;
        for (e, ts) in last { db.execute("UPDATE c_field SET updated = ?1 WHERE k = ?2", params![ts, e]).map_err(dbe)?; }
        db.execute_batch("COMMIT").map_err(dbe)?;
    }
    // GETTER VALUES ARE EPHEMERAL (#1143, operator 2026-11-24): a store written before that kept them in the rows, stamped as a getter's write. Remove them, once (`user_version`).
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(dbe)?;
    if version < 1 {
        let keys: Vec<String> = db.prepare(&format!("SELECT k FROM {ROWS} WHERE body LIKE '%trigger:field:getter:%' OR body LIKE '%trigger:field:rebuild%'")).map_err(dbe)?
            .query_map([], |r| r.get(0)).map_err(dbe)?.filter_map(|r| r.ok()).collect();
        db.execute_batch("BEGIN").map_err(dbe)?;
        for k in keys {
            let body: String = db.query_row(&format!("SELECT body FROM {ROWS} WHERE k = ?"), params![k], |r| r.get(0)).map_err(dbe)?;
            let Ok(mut row) = serde_json::from_str::<J>(&body) else { continue };
            let gone: Vec<String> = row["writers"].as_object().map(|w| w.iter().filter(|(_, v)| v.as_str().map_or(false, is_getter_write)).map(|(p, _)| p.clone()).collect()).unwrap_or_default();
            if gone.is_empty() { continue; }
            for p in &gone {
                if let Some(o) = row["props"].as_object_mut() { o.remove(p); }
                if let Some(o) = row["writers"].as_object_mut() { o.remove(p); }
            }
            db.execute(&format!("UPDATE {ROWS} SET body = ?1 WHERE k = ?2"), params![row.to_string(), k]).map_err(dbe)?;
        }
        db.execute_batch("COMMIT").map_err(dbe)?;
        db.execute_batch("PRAGMA user_version = 1").map_err(dbe)?;
    }
    Ok(())
}

impl Host {
    pub fn open(o: Options) -> Result<Host, String> {
        let db = match &o.store {
            Some(p) => Connection::open(p).map_err(|e| format!("store {p}: {e}"))?,
            None => Connection::open_in_memory().map_err(dbe)?,
        };
        db.busy_timeout(Duration::from_millis(5000)).map_err(dbe)?;
        if o.store.is_some() { let _: String = db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).map_err(dbe)?; db.execute_batch("PRAGMA synchronous = NORMAL").map_err(dbe)?; }   // WAL + NORMAL: a power loss may lose the last commits, never corrupts (what the Python store does too)
        for t in [ROWS, JOURNAL] {
            db.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {t} (k TEXT PRIMARY KEY, body TEXT NOT NULL)")).map_err(dbe)?;
        }
        migrate(&db)?;
        db.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {VECTORS} (k TEXT PRIMARY KEY, cls TEXT NOT NULL, data BLOB NOT NULL)")).map_err(dbe)?;
        let journal_next = db.query_row(&format!("SELECT MAX(k) FROM {JOURNAL}"), [], |r| r.get::<_, Option<String>>(0)).map_err(dbe)?.and_then(|k| k.parse::<u64>().ok()).map_or(0, |k| k + 1);   // the primary key's index: no scan
        // the vector store (vecstore.rs): every stored vector comes into its class's matrix at open, in key order (the order means nothing to an answer)
        let stored_vectors: Vec<(String, String, Vec<u8>)> = db.prepare(&format!("SELECT k, cls, data FROM {VECTORS} ORDER BY k")).map_err(dbe)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(dbe)?.filter_map(|r| r.ok()).collect();
        let db = Arc::new(Mutex::new(db));
        let mut core = Core::new();
        for (k, cls, data) in stored_vectors { if let Ok(w) = crate::vecstore::bytes_to_words(&data) { let _ = core.vectors.put(&cls, &k, &w); } }
        crate::recall::load_seed(&mut core);   // the recall policy's dials (`recall:dials`, `recall::defaults()`): the recall part of the banner reads them
        core.set_ns(SEAT_NS);   // the graph link: ids under `membrane::` and bare ids are this VM's, any other `ns::` is foreign (docs/graph-link.md, 15b)
        core.queue_writes = false;   // a field host runs no trigger engine: the queue would only hold every write's values (vm.rs `queue_writes`)
        if o.store.is_some() { core.loader = Some(stored_loader(db.clone())); }   // a lazy entity a setter writes loads from the store
        let mut waiter = None;
        if o.effects {
            let st = match &o.store {
                Some(p) => crate::store::Store::with_exec(p, Arc::new(crate::sqlexec::NativeSqlExec::new(p)?)),
                None => crate::store::Store::io_only(&std::env::current_dir().map(|d| d.to_string_lossy().to_string()).unwrap_or_default()),
            };
            st.set_plain(o.plain, o.bind.clone());
            waiter = Some(st.waiter());
            core.store = Some(st);
        }
        let mut fields = Fields::goalgraph();
        core.mapped = fields.mapped_handle();
        core.members = fields.members_handle(); core.verbs = fields.verbs_handle(); core.uncovered = fields.uncovered_handle(); core.props = fields.props_handle(); core.facets = fields.facets_handle(); core.defs = fields.defs_handle(); core.storage = fields.storage_handle(); core.set_lazy(fields.lazy_handle());   // the core reads the classes' modes too (`.pinned`)
        fields.inbound_by_host = true;
        fields.recall = true;   // the guard of `recall:dials`: a write that fails its guard is put back (fields.rs `recall_on`)
        fields.calls_refused = true;
        fields.set_derivation(o.derivation);   // the boot fact `field_derivation` (docs/field-as-derivation.md)
        for n in ENGINE_VOCAB { fields.register_engine_prop(n); }   // the engine's own vocabulary, BEFORE packs load (the full rewrite)
        // TRUST BY POSITION: nothing is privileged at open (not even a pack named `boot`); `load_app(.., trusted)` marks the first app's packs
        let pack_dir = o.store.as_ref().and_then(|p| std::path::Path::new(p).parent()).map(|d| d.join("packs"));   // the model's packs, as files (mirrored on write, loaded at boot): docs/field-as-derivation.md
        let h = Host { eng: Mutex::new((core, fields, 0)), db, journal: Mutex::new(vec![]), journal_next: std::sync::atomic::AtomicU64::new(journal_next), llm_calls: Mutex::new(vec![]), llm_next: std::sync::atomic::AtomicU64::new(1), fwd_q: Mutex::new(vec![]), peer_out: Mutex::new(vec![]), refused_reads: Mutex::new(Default::default()), pending_since: Mutex::new(Default::default()), fwd_next: std::sync::atomic::AtomicU64::new(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64)), clock: o.clock, derivation: o.derivation, pack_dir, waiter, refusals: Mutex::new(Default::default()), packs_dirty: AtomicBool::new(false), py_dirty: Default::default(), props_reads: Default::default(), wal: o.store.as_ref().map(|p| std::path::PathBuf::from(format!("{p}-wal"))), depth: Default::default(), commits: Default::default(), pending: Mutex::new(None), wrote: AtomicBool::new(false), round_ts: Default::default(), warm_rows: std::sync::atomic::AtomicUsize::new(DEFAULT_WARM_ROWS), warm: Default::default(), memory: Default::default(), rss_reading: Default::default(), relief: Default::default() };
        // TEST ONLY: CLIFFVM_GETTER_THREADS (and CLIFFVM_PREFETCH_MIN_US) turn the parallel getters on in every host this process opens, so a whole test suite can be run on them (docs/waves.md, 5e)
        if let Some(n) = std::env::var("CLIFFVM_GETTER_THREADS").ok().and_then(|v| v.parse::<usize>().ok()) { h.set_getter_threads(n, std::env::var("CLIFFVM_PREFETCH_MIN_US").ok().and_then(|v| v.parse().ok()).unwrap_or(0)); }
        Ok(h)
    }

    /// Whether the named pack holds the privilege (exempt from rule B): the packs of the first app (the root of trust, by the host), any other by a
    /// privileged writer's grant.
    pub fn pack_privileged(&self, name: &str) -> bool { self.eng().1.is_privileged(name) }
    pub fn now(&self) -> f64 { (self.clock)() }
    /// The VM-provided `updated` of an entity: the time of its last write (the engine's copy; 0 when it has none).
    pub fn updated(&self, eid: &str) -> f64 { self.eng().0.updated.get(eid).copied().unwrap_or(0.0) }
    /// The same as the store's `updated` column holds it (None: no row).
    pub fn stored_updated(&self, eid: &str) -> Option<f64> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.flush(&db);
        db.query_row(&format!("SELECT updated FROM {ROWS} WHERE k = ?"), params![eid], |r| r.get(0)).optional().ok().flatten()
    }
    pub fn storage_of(&self, cls: &str) -> crate::fields::Storage { self.eng().1.storage_of(cls) }
    fn eng(&self) -> std::sync::MutexGuard<'_, Engine> { self.eng.lock().unwrap_or_else(|e| e.into_inner()) }
    /// The engine, for the boot plan's walker (plan.rs takes the lock itself, never held while a step runs).
    pub fn engine(&self) -> &Mutex<Engine> { &self.eng }

    /// The AUTHORED change feed since `since` (`changes(since)`): rows `{seq, eid, prop, new, by}` -- the input a mind reads over the link (`Op::Changes`).
    pub fn feed(&self, since: i64) -> Vec<J> {
        let g = self.eng();
        g.0.changes.iter().filter(|c| c.get("seq").and_then(J::as_i64).unwrap_or(0) > since).cloned().collect()
    }

    /// The seq of the newest authored change (the feed's head): a mind scoped to its subscriptions still advances its cursor to the TRUE head, so a gap it could not see (machinery) is not re-read for ever.
    pub fn feed_head(&self) -> i64 {
        let g = self.eng();
        g.0.changes.back().and_then(|c| c.get("seq").and_then(J::as_i64)).unwrap_or(0)
    }

    // ---- packs -------------------------------------------------------------------------------------------------------
    pub fn load_pack(&self, name: &str, text: &str) -> Result<(), String> { self.eng().1.set_pack(name, text) }

    /// Load an APP (docs/c1f-layers.md): a folder `<name>.c1f/` or one pack file (the loader tells them apart). The `.c1f` files of a folder (its
    /// whole tree) are packs, loaded in dependency order (a pack after the packs of this app it imports; of those ready, the alphabetically first
    /// path next); every other file is data, not loaded here. A pack whose name is already loaded is skipped (the lower layer stays). `trusted`
    /// is the root of trust: the packs loaded here are marked privileged by the host (the FIRST app only; nothing is trusted by name).
    pub fn load_app(&self, path: &std::path::Path, trusted: bool) -> Result<Loaded, String> {
        let mut files = vec![];
        if path.is_dir() { crate::apps::pack_files(path, &mut files).map_err(|e| format!("{}: {e}", path.display()))?; } else { files.push(path.to_path_buf()); }
        let mut packs = vec![];
        for p in files {
            let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if self.eng().1.has_pack(&name) { continue; }
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            packs.push((name, text));
        }
        let mut l = Loaded { names: vec![], msgs: vec![] };
        for (name, text) in crate::apps::in_dependency_order(packs) {
            if trusted { self.eng().1.note_grant(&name, true, "host"); }
            self.eng().1.register_boot_pack(&name);   // the ENGINE's own pack (a dist file): the closure does not guard it (docs/field-as-derivation.md)
            if let Err(e) = self.load_pack(&name, &text) {
                if !(e.contains("isn't loaded") || e.contains("isn't active")) { l.msgs.push(e); }
            }
            l.names.push(name);
        }
        for (n, why) in self.eng().1.pack_errors.clone() {
            if !why.is_empty() && !(why.contains("dom")) { l.msgs.push(format!("pack {n}: {why}")); }
        }
        if trusted { self.packs_dirty.store(true, Ordering::SeqCst); }
        Ok(l)
    }

    /// Start-up: compute every getter once and keep the values, running no setter (a rebuild runs no effects).
    pub fn rebuild(&self) {
        // the start arms every scheduled definition from its text: the stored entities of a class that has one are loaded first (the others stay as they are, lazy)
        let wanted: Vec<String> = { let g = self.eng(); let want = g.1.scheduled_classes(); if want.is_empty() { vec![] } else { g.0.unloaded.iter().filter(|(_, c)| want.contains(*c)).map(|(e, _)| e.clone()).collect() } };
        for e in &wanted { self.ensure_loaded(e, self.now()); }
        if !wanted.is_empty() { self.settle_loaded(); }
        let _t = self.txn();
        let now = self.now();
        { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.rebuild(core, now, seq); }
        self.drain_apply();
    }

    // ---- hearing -----------------------------------------------------------------------------------------------------
    /// An outside write: journalled (the engine can not re-derive it), stored, heard by the engine, and what the engine made of it applied.
    pub fn write(&self, eid: &str, prop: &str, new: J, writer: &str) {
        // an outside None written to an ENTITY (no property) is its death, the mirror of a birth: journalled as the `retire = true` it is, so a replay destroys it again
        let (prop, new) = if prop.is_empty() && new.is_null() { ("retire", json!(true)) } else { (prop, new) };
        if crate::vm::vm_provided(prop).is_some() { return; }   // the VM's own, read-only: refused, not journalled
        if self.eng().0.is_def(eid) { return; }   // a definition exposed as an entity (#1143): read-only, dropped, not journalled
        let ts = self.now();
        // a MAPPED class's `v` is journalled COMPACT (base64 of the f16 bytes), so a replay restores the same f16 values; a refused one is a receipt, not a journal line
        let new = match self.vector_form(eid, prop, new, ts, !writer.starts_with("driver:")) { Ok(n) => n, Err(()) => return };
        self.journal_push(Line::Write { ts, writer: writer.into(), eid: eid.into(), prop: prop.into(), new: new.clone() });
        self.inject_write(ts, eid, prop, new, writer, writer);
    }

    /// The class of a loaded entity (the eid's when it is not loaded) when it is MAPPED, else None.
    fn mapped_class(&self, eid: &str) -> Option<String> {
        let g = self.eng();
        let cls = g.0.docs.get(eid).map(|e| e.cls.clone()).unwrap_or_else(|| class_of_eid(eid));
        g.0.is_mapped(&cls).then_some(cls)
    }

    /// An outside write of `v` to an entity of a MAPPED class, in its compact form; any other write passes as it is. A refusal (not a list of numbers, the wrong dimension) is
    /// told by a receipt on the entity (`refused`) and returns Err; the very same stored values are a no-op (Err too: nothing to do, nothing to journal).
    fn vector_form(&self, eid: &str, prop: &str, new: J, ts: f64, declared_only: bool) -> Result<J, ()> {
        let declared = self.eng().1.declares_prop(prop);
        if declared { self.ensure_loaded(eid, ts); }
        let typed = if declared { let g = self.eng(); g.1.prop_type_error(&g.0, eid, prop, &new) } else { None };
        if let Some(why) = typed {
            let _t = self.txn();
            let _r = self.round_at(ts);
            { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.refuse_outside(core, eid, why, ts, &mut s); *seq = s; }
            self.drain_apply();
            return Err(());
        }
        if declared_only && !new.is_null() {
            self.ensure_loaded(eid, ts);
            let why = { let g = self.eng(); g.1.undeclared_error(&g.0, eid, prop, &new) };
            if let Some(why) = why {
                let _t = self.txn();
                let _r = self.round_at(ts);
                { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.refuse_outside(core, eid, why, ts, &mut s); *seq = s; }
                self.drain_apply();
                return Err(());
            }
        }
        if prop != crate::vm::VECTOR_PROP || self.mapped_class(eid).is_none() { return Ok(new); }
        self.ensure_loaded(eid, ts);
        let r = self.eng().0.vector_in(eid, &new);
        match r {
            Ok(Some(c)) => Ok(c),
            Ok(None) => Err(()),
            Err(why) => {
                let _t = self.txn();
                let _r = self.round_at(ts);
                { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.refuse_outside(core, eid, why, ts, &mut s); *seq = s; }
                self.drain_apply();
                Err(())
            }
        }
    }

    /// The vector table follows a `v` write (compact: the bytes; null: gone) and the row shows the summary instead of the numbers. -> the value the ROW keeps.
    fn vector_row(&self, eid: &str, prop: &str, new: &J) -> J {
        if prop != crate::vm::VECTOR_PROP { return new.clone(); }
        let Some(cls) = self.mapped_class(eid) else { return new.clone() };
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        match crate::vecstore::words_of_compact(new) {
            Some(Ok(w)) => { self.exec(&db, &format!("INSERT INTO {VECTORS} (k, cls, data) VALUES (?1, ?2, ?3) ON CONFLICT(k) DO UPDATE SET cls = excluded.cls, data = excluded.data"), params![eid, cls, crate::vecstore::words_to_bytes(&w)]); crate::vecstore::summary(w.len()) }
            _ if new.is_null() => { self.exec(&db, &format!("DELETE FROM {VECTORS} WHERE k = ?1"), params![eid]); J::Null }
            _ => new.clone(),
        }
    }

    /// An outside birth (a request, the boot's entity): journalled, stored, loaded, its getters run.
    pub fn born(&self, eid: &str, cls: &str, props: Map<String, J>, writer: &str) {
        let mut props = props;
        // a MAPPED class's `v` is not a birth property (it would sit in the row and the journal as numbers): it is written right after the birth
        let v = if self.eng().0.is_mapped(cls) { props.remove(crate::vm::VECTOR_PROP) } else { None };
        self.born_plain(eid, cls, props, writer);
        if let Some(v) = v { self.write(eid, crate::vm::VECTOR_PROP, v, writer); }
    }

    fn born_plain(&self, eid: &str, cls: &str, props: Map<String, J>, writer: &str) {
        let ts = self.now();
        // the properties of a birth are writes: the ones no class of the entity declares are not kept (a receipt on the entity each), nothing of them is journalled
        let all = crate::vm::birth_props(cls, props.clone());
        let cl: Vec<String> = all.get("parents").map(crate::vm::parent_names).filter(|l| !l.is_empty()).unwrap_or_else(|| vec![cls.to_string()]);
        let mut kept = Map::new();
        let mut refused: Vec<String> = vec![];
        for (k, v) in props { match if v.is_null() { None } else { self.eng().1.undeclared_in(&cl, eid, &k, &v) } { Some(why) => refused.push(why), None => { kept.insert(k, v); } } }
        let props = kept;
        self.journal_push(Line::Born { ts, writer: writer.into(), eid: eid.into(), cls: cls.into(), props: props.clone(), by: None });
        self.inject_born(ts, eid, cls, props, writer, writer, None);
        for why in refused {
            let _t = self.txn();
            let _r = self.round_at(ts);
            { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.refuse_outside(core, eid, why, ts, &mut s); *seq = s; }
            self.drain_apply();
        }
    }

    /// The cause of an entity's birth (`<entity>.born_by`): None for one that has none. A stored entity that is not loaded loads first.
    pub fn born_by(&self, eid: &str) -> Option<String> {
        if self.eng().0.unloaded.contains_key(eid) { self.ensure_loaded(eid, self.now()); self.settle_loaded(); }
        self.eng().0.born_by.get(eid).cloned()
    }

    fn round_at(&self, ts: f64) -> RoundTs<'_> { RoundTs { h: self, prev: self.round_ts.swap(ts.to_bits(), Ordering::SeqCst) } }
    /// The time a write applied now is stamped with: its round's (an outside write's own time), else the clock.
    fn stamp_ts(&self) -> f64 { match self.round_ts.load(Ordering::SeqCst) { 0 => self.now(), b => f64::from_bits(b) } }

    /// `engine_writer` is what the engine sees `stamp` what the store keeps.
    pub(crate) fn inject_write(&self, ts: f64, eid: &str, prop: &str, new: J, engine_writer: &str, stamp: &str) {
        let _t = self.txn();
        let _r = self.round_at(ts);
        self.ensure_loaded(eid, ts);
        let new = match self.vector_form(eid, prop, new, ts, false) { Ok(n) => n, Err(()) => return };   // a replayed line is compact already; the same values stored are a no-op
        let row = self.vector_row(eid, prop, &new);
        self.store_prop(eid, None, prop, &row, stamp);
        let new_py = if prop == "py" { new.clone() } else { J::Null };
        if prop == "text" { self.pack_text(eid, &new); }
        if prop == "privileged" { self.note_outside_grant(eid, &new, stamp); }
        {
            let mut g = self.eng();
            let (core, f, seq) = &mut *g;
            let old = core.docs.get(eid).and_then(|e| e.props.get(prop).cloned()).unwrap_or(J::Null);
            *seq += 1;
            let w = Write { eid: eid.into(), prop: prop.into(), new, old, writer: engine_writer.into(), chain: json!({}), seq: *seq };
            core.hear(w.clone(), None, ts);
            let mut s = *seq;
            f.react(core, &NullHost, w, ts, &mut s);
            *seq = s;
        }
        self.drain_apply();
        if prop == "py" && engine_writer != PACK_WRITER { self.pack_py(ts, eid, &new_py, engine_writer, stamp); }
    }

    // ---- the graph link (docs/graph-link.md, 15b): the same notices and applies as the browser's `Field` -----------------------------------------------
    /// Tell the engine its own namespace (default `membrane`).
    pub fn set_ns(&self, ns: &str) { self.eng().0.set_ns(ns); }
    /// Apply what a foreign owner sent (a replica: RAM only, never stored, never journalled) and the round it causes.
    pub fn feed_val(&self, eid: &str, val: crate::fields::LinkVal, rev: f64) {
        let _t = self.txn();
        let ts = self.now();
        { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.apply_val(core, &NullHost, eid, rev, val, ts, &mut s); *seq = s; }
        self.drain_apply();
    }
    /// The notices since the last call: (subs, unsubs, due).
    pub fn link_notices(&self) -> (Vec<J>, Vec<J>, Option<f64>) { self.eng().1.link_drain() }
    /// A reconnect: the next notices announce every subscription again.
    pub fn link_reset(&self) { self.eng().1.link_reset(); }
    /// The revisions held per replica.
    pub fn replica_revs(&self) -> Vec<(String, f64)> { self.eng().0.replica_revs() }

    /// How many times `instances(<class>)` walked every loaded entity so far (the engine's cache misses): a count of work for the tests.
    pub fn inst_scans(&self) -> u64 { self.eng().0.inst_scans() }

    pub(crate) fn inject_born(&self, ts: f64, eid: &str, cls: &str, props: Map<String, J>, engine_writer: &str, stamp: &str, by: Option<&str>) {
        let _t = self.txn();
        let _r = self.round_at(ts);
        self.ensure_loaded(eid, ts);
        let props = crate::vm::birth_props(cls, props);   // the eid class is the birth default of the class list (the journal keeps what was said)
        self.store_born(eid, cls, &props, stamp, by);
        let both = props.contains_key("text") && props.contains_key("py") && eid.starts_with(PACK_PREFIX);
        let born_py = props.get("py").cloned().filter(|_| eid.starts_with(PACK_PREFIX) && !both);
        if both { self.refusals.lock().unwrap_or_else(|e| e.into_inner()).insert(eid[PACK_PREFIX.len()..].to_string(), "give text or py, not both: py is the same pack as Python".into()); self.packs_dirty.store(true, Ordering::SeqCst); }
        else if let Some(t) = props.get("text") { self.pack_text(eid, t); }
        if let Some(v) = props.get("privileged") { self.note_outside_grant(eid, v, stamp); }
        {
            let mut g = self.eng();
            let (core, f, seq) = &mut *g;
            let keys: Vec<String> = props.keys().cloned().collect();
            f.arrive(core, eid.into(), cls.into(), props, ts);
            core.stamp_changed(eid, keys, ts);   // the first values are a change, at the birth's time
            f.set_round_by(stamp);   // the birth round's signals carry the birth's writer (docs/signals.md)
            if let Some(b) = by { core.born_by.insert(eid.to_string(), b.to_string()); }
            f.settle(core, &NullHost, ts, seq);
        }
        self.drain_apply();
        if let Some(py) = born_py { self.pack_py(ts, eid, &py, engine_writer, stamp); }
    }

    /// Replay: apply a journal to this (fresh) host, line by line. The lines are journalled again (the new journal equals the old one).
    pub fn replay(&self, lines: &[Line]) {
        for l in lines {
            self.journal_push(l.clone());
            match l {
                Line::Born { ts, writer, eid, cls, props, by } => self.inject_born(*ts, eid, cls, props.clone(), writer, writer, by.as_deref()),
                Line::Write { ts, writer, eid, prop, new } => {
                    let seen = writer.strip_prefix("host:").unwrap_or(writer);
                    let seen = if seen.starts_with("driver:") { format!("field:{seen}") } else { seen.to_string() };   // a journalled receipt is the engine's own write again: as it was written live
                    self.inject_write(*ts, eid, prop, new.clone(), &seen, writer)
                }
            }
        }
    }

    // ---- the loop ----------------------------------------------------------------------------------------------------
    /// One turn: the door's requests come in (outside births), the engine settles what the drivers' threads finished, its output is applied.
    pub fn pump(&self) {
        for _ in 0..16 {
            let now = self.now();
            let inbound = { let g = self.eng(); g.0.inbound() };
            let mut had = !inbound.is_empty();
            for (e, cls, props) in inbound { self.born_at(now, &e, &cls, props, DOOR_WRITER); }
            // the model calls a setter asked for: one `LlmCall:<n>` entity each, born here (an effect's request, never journaled: a replay asks again through its setters)
            let asked: Vec<J> = std::mem::take(&mut *self.llm_calls.lock().unwrap_or_else(|e| e.into_inner()));
            for c in asked {
                let n = self.llm_next.fetch_add(1, Ordering::SeqCst);
                let props = match c { J::Object(m) => m, other => { let mut m = Map::new(); m.insert("prompt".into(), other); m } };
                self.inject_born(now, &format!("{}:{n}", crate::fields::LLM_CLASS), crate::fields::LLM_CLASS, props, "field:llm", &stamp_virtual_writer("llm"), None);
                had = true;
            }
            // the writes a setter made to an entity another namespace owns go to its OWNER: appended to the pending writes of the owner's link (the `wr` of the link, state of the Rust driver: no entity is made for a
            // write), which carries them. Nobody linked for that namespace: the WRITER is refused, on the spot, as for any refused write.
            let sent: Vec<(String, String, J, String)> = std::mem::take(&mut *self.fwd_q.lock().unwrap_or_else(|e| e.into_inner()));
            for (id, prop, value, by) in sent {
                if id.split_once("::").is_none() { continue }
                self.peer_out.lock().unwrap_or_else(|e| e.into_inner()).push((id, prop, value, by));   // the links of that namespace carry it (peers.rs, pagelink.rs)
                had = true;
            }
            { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.settle(core, &NullHost, now, seq); }
            let applied = self.drain_apply();
            if self.refuse_unlinked_reads() { had = true; }   // a read of a namespace no link is up to says so
            if self.time_out_pending_reads() { had = true; }  // a read that has waited too long for a namespace that is up says so
            if !applied && !had { break; }
        }
    }

    fn born_at(&self, ts: f64, eid: &str, cls: &str, props: Map<String, J>, writer: &str) {
        self.journal_push(Line::Born { ts, writer: writer.into(), eid: eid.into(), cls: cls.into(), props: props.clone(), by: None });
        self.inject_born(ts, eid, cls, props, writer, writer, None);
    }

    /// The clock input: armed waits come due.
    pub fn tick(&self) {
        {
            let _t = self.txn();
            let now = self.now();
            { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.tick(core, &NullHost, now, seq); }
            self.drain_apply();
        }
        self.wake_due();       // the schedule line: what is armed for now runs (a replay never ticks, so it runs no timer)
        self.stats_tick();     // the eval accounting's window (stats.rs): publishes `Stats:eval` when due
        self.activity_tick();  // the activity window (stats.rs): `Activity:main`, while something reads it
        self.trim_wal();       // after the round's transaction has committed: a checkpoint cannot run inside one
    }

    /// The one wake of the schedule line (docs/time.md): every definition armed for now or earlier is fired, each as an outside write `fired_<k> = <its second>` (writer `schedule`; stored and journalled, so a replay
    /// re-derives what it did and arms nothing it need not). A look at the earliest armed second when nothing is due. -> whether any fired.
    pub fn wake_due(&self) -> bool {
        let now = self.now();
        let due = { let mut g = self.eng(); if g.1.next_wake().map_or(true, |t| t > now) { return false; } g.1.take_due(now) };
        for (eid, prop, at) in &due { if self.exists(eid) { self.write(eid, prop, json!(at), crate::fields::SCHEDULE_WRITER); } }
        !due.is_empty()
    }
    /// The second the next scheduled definition is armed for, if any.
    pub fn next_wake(&self) -> Option<f64> { self.eng().1.next_wake() }

    /// A log over WAL_LIMIT_BYTES is folded into the file and truncated. The attempt waits at most 50 ms for readers (the engine's thread must not stall),
    /// and a reader that is still there leaves it for the next tick.
    fn trim_wal(&self) {
        let Some(w) = &self.wal else { return };
        let lim = WAL_LIMIT_BYTES.load(Ordering::SeqCst);
        if lim == 0 || std::fs::metadata(w).map(|m| m.len()).unwrap_or(0) <= lim { return; }
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.busy_timeout(Duration::from_millis(50));
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        let _ = db.busy_timeout(Duration::from_millis(5000));
    }

    /// Run until `stop`: pump, tick every `tick_s`, wait for the drivers (50 ms at most). `each` runs after every turn.
    pub fn run(&self, stop: &AtomicBool, tick_s: f64, each: &mut dyn FnMut(&Host)) {
        let mut last = self.now();
        while !stop.load(Ordering::SeqCst) {
            self.pump();
            if self.now() - last >= tick_s { self.tick(); last = self.now(); } else { self.wake_due(); }
            let warming = self.warm_step();   // the warm boot, a slice between turns: the door is never kept waiting for it
            each(self);
            if warming { continue; }
            match &self.waiter { Some(w) => { w.wait(Some(Duration::from_millis(50))); } None => std::thread::sleep(Duration::from_millis(50)) }
        }
        if let Some(w) = &self.waiter { w.interrupt_all(); }
    }

    // ---- writes to another namespace's entities: carried by the link of that namespace (peers.rs), refused to the writer when it cannot be ------------------------------------------------------
    /// A link to `ns` is up (a peer said hello) or gone: a write to an entity of that namespace is carried while it is up, and refused in the round of the write when it is not.
    pub fn set_linked(&self, ns: &str, up: bool) { let mut g = self.eng(); if up { g.0.linked.insert(ns.to_string()); } else { g.0.linked.remove(ns); } }
    /// Tell the WRITER of a write that its owner refused it (or left before answering): the `refused` receipt on it, as for any refused write.
    pub fn refuse(&self, writer: &str, reason: String) {
        let now = self.now();
        { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.refuse_outside(core, writer, reason, now, &mut s); f.outbox_move(core, writer, -1, &mut s, now); *seq = s; }
        self.drain_apply();
    }
    /// The owner took a write of `writer`'s (the peer's `res` was `ok`): one less on its way (`outbox`).
    pub fn answered(&self, writer: &str) {
        let now = self.now();
        { let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.outbox_move(core, writer, -1, &mut s, now); *seq = s; }
        self.drain_apply();
    }
    /// A read of an entity of a namespace no link is up to would be `pending` for ever (nobody can answer): it is refused instead, once per entity, in the words of a refused write. When the link comes up the owner's
    /// answer replaces it (the key is let go here, and the driver asks for what the engine reads); when the link goes, what was read says so. -> whether any was refused.
    fn refuse_unlinked_reads(&self) -> bool {
        let keys = self.link_keys();
        let linked = self.eng().0.linked.clone();
        let mut done = self.refused_reads.lock().unwrap_or_else(|e| e.into_inner());
        let live: std::collections::HashSet<&String> = keys.iter().map(|(e, _)| e).collect();
        done.retain(|e| live.contains(e));
        let mut todo: Vec<(String, String)> = vec![];
        let mut up: Vec<String> = vec![];
        for (eid, _) in &keys {
            let ns = eid.split_once("::").map_or("", |x| x.0);
            if linked.contains(ns) { if done.remove(eid) { up.push(eid.clone()); } continue }
            if done.insert(eid.clone()) { todo.push((eid.clone(), ns.to_string())); }
        }
        drop(done);
        for eid in up { let now = self.now(); let mut g = self.eng(); let (core, f, seq) = &mut *g; let mut s = *seq; f.unrefuse(core, &NullHost, &eid, now, &mut s); *seq = s; }
        let any = !todo.is_empty();
        for (eid, ns) in todo { let rev = self.fwd_next.fetch_add(1, Ordering::SeqCst) as f64; self.feed_val(&eid, crate::fields::LinkVal::Refused(format!("{ns} is not connected")), rev); }
        any
    }
    /// The boot facts `vector_index_*` (`vecindex::IndexParams`): the classes that have enough vectors get their graph now, the others when they grow to it. None: the exact scan.
    pub fn set_vector_index(&self, p: Option<crate::vecindex::IndexParams>) -> Result<(), String> { self.eng().0.vectors.set_index(p) }
    /// The time a read of another namespace may stay pending (seconds): the owner's number (the fact `pending_s`); unset, a pending read waits for its owner.
    pub fn set_pending_s(&self, seconds: f64) { self.eng().0.pending_s = Some(seconds); }
    /// A read of a namespace that IS linked and stays pending past its time (`Core::pending_s`, or the entity's `wait_s` when larger) reads `refused: timeout: ...` from then on and its readers run again; the owner's value replaces it.
    /// -> whether any read timed out now.
    fn time_out_pending_reads(&self) -> bool {
        let keys = self.link_keys();
        let mut g = self.eng();
        let (core, f, seq) = &mut *g;
        let mut since = self.pending_since.lock().unwrap_or_else(|e| e.into_inner());
        let live: std::collections::HashSet<&(String, String)> = keys.iter().collect();
        since.retain(|k, _| live.contains(k));
        let still: std::collections::BTreeSet<(String, String)> = core.timed_out.iter().filter(|k| live.contains(k) && core.read_pending(&k.0, &k.1)).cloned().collect();
        core.timed_out = still;
        let mut woke: Vec<(String, String)> = vec![];
        for (eid, prop) in &keys {
            let Some((ns, _)) = eid.split_once("::") else { continue };
            let k = (eid.clone(), prop.clone());
            if !core.linked.contains(ns) || !core.read_pending(eid, prop) { since.remove(&k); continue }
            let t0 = *since.entry(k.clone()).or_insert_with(std::time::Instant::now);
            if core.pending_limit(eid).map_or(false, |lim| t0.elapsed().as_secs_f64() >= lim) && core.timed_out.insert(k.clone()) { woke.push(k); }
        }
        drop(since);
        let any = !woke.is_empty();
        let ts = self.now();
        for (eid, prop) in woke { let mut s = *seq; f.wake_read(core, &NullHost, &eid, &prop, ts, &mut s); *seq = s; }
        drop(g);
        if any { self.drain_apply(); }
        any
    }
    /// The writes to another namespace's entities that a link carries: (id, prop, value, the writer's entity), those whose namespace `mine` says are this link's, taken once.
    pub fn take_forwarded(&self, mine: &dyn Fn(&str) -> bool) -> Vec<(String, String, J, String)> {
        let mut q = self.peer_out.lock().unwrap_or_else(|e| e.into_inner());
        let (take, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut *q).into_iter().partition(|(id, ..)| mine(id.split_once("::").map_or("", |x| x.0)));
        *q = keep;
        take
    }
    /// What the engine reads of other namespaces now, as (eid, prop): what the owners' links are asked for.
    pub fn link_keys(&self) -> Vec<(String, String)> { self.eng().1.link_keys() }

    // ---- the engine's output -----------------------------------------------------------------------------------------
    /// Take what the engine did since the last drain and apply it to the store, stamped. -> whether there was any.
    fn drain_apply(&self) -> bool {
        crate::span!("drain_apply");
        let _t = self.txn();
        self.fault_wanted();
        let (out, calls) = { let mut g = self.eng(); let f = &mut g.1; (std::mem::take(&mut f.out), std::mem::take(&mut f.calls)) };
        if !calls.is_empty() { self.llm_calls.lock().unwrap_or_else(|e| e.into_inner()).extend(calls); }   // the next `pump` births them
        let fwd = { let mut g = self.eng(); std::mem::take(&mut g.1.fwd) };
        if !fwd.is_empty() { self.fwd_q.lock().unwrap_or_else(|e| e.into_inner()).extend(fwd); }   // the next `pump` births them
        let any = !out.is_empty();
        let ts = self.stamp_ts();
        let reactions = self.reactions_of(&out);
        // the packs whose `text` this batch wrote: the reply tells whether each loaded (#1143, the silent pack: see `pack_reactions`)
        let text_empty = |w: &J| w["new"].as_str().map_or(true, |t| t.trim().is_empty());
        let packs_emptied: Vec<String> = out.iter().filter(|w| w["prop"] == "text" && text_empty(w)).filter_map(|w| w["eid"].as_str()).filter_map(|e| e.strip_prefix(PACK_PREFIX)).filter(|n| !n.is_empty()).map(String::from).collect();
        let packs_written: Vec<String> = out.iter().filter(|w| (w["prop"] == "text" && !text_empty(w)) || w["prop"] == "py").filter_map(|w| w["eid"].as_str()).filter_map(|e| e.strip_prefix(PACK_PREFIX)).filter(|n| !n.is_empty()).map(String::from).collect();
        let mut py_writes: Vec<(String, J, String, String)> = vec![];
        for w in out {
            if let Some(cls) = w.get("born").and_then(|c| c.as_str()) {
                let eid = w["eid"].as_str().unwrap_or("").to_string();
                let stamp = if w.get("virt") == Some(&json!(true)) { stamp_virtual_writer("create") } else { stamp_born_writer(cls) };
                let stamp = if self.eng().0.is_mapped_journalled(&class_of_eid(&eid)) { mapped_stamp(&stamp) } else { stamp };   // a MAPPED class's entities are journalled whole (docs/cliffvm.md), unless its line says `derived`
                let by = w.get("by").and_then(|b| b.as_str()).map(String::from);
                self.store_born(&eid, cls, &Map::new(), &stamp, by.as_deref());
                if is_outside(&stamp) { self.journal_push(Line::Born { ts, writer: stamp, eid, cls: cls.into(), props: Map::new(), by }); }
                continue;
            }
            let (Some(eid), Some(prop)) = (w["eid"].as_str(), w["prop"].as_str()) else { continue };
            let stamp = if w.get("virt") == Some(&json!(true)) { stamp_virtual_writer(w["writer"].as_str().unwrap_or("")) } else { stamp_driver_writer(w["writer"].as_str().unwrap_or("")).unwrap_or_else(|| stamp_writer(w["writer"].as_str().unwrap_or(""))) };
            let stamp = if !is_getter_write(&stamp) && self.mapped_class(eid).map_or(false, |c| self.eng().0.is_mapped_journalled(&c)) { mapped_stamp(&stamp) } else { stamp };   // likewise: what a rule writes to a MAPPED class's entity is journalled (a getter's value is computed again)
            let row = self.vector_row(eid, prop, &w["new"]);   // a MAPPED `v`: the table takes the bytes, the row keeps the summary; the journal line below keeps the compact form
            self.store_prop(eid, None, prop, &row, &stamp);
            if prop == "text" { self.pack_text(eid, &w["new"]); }
            if prop == "py" && eid.starts_with(PACK_PREFIX) { py_writes.push((eid.to_string(), w["new"].clone(), w["writer"].as_str().unwrap_or("").to_string(), stamp.clone())); }
            if prop == "privileged" && eid.starts_with(PACK_PREFIX) { self.packs_dirty.store(true, Ordering::SeqCst); }   // `granted_by` is mirrored
            if is_outside(&stamp) { self.journal_push(Line::Write { ts, writer: stamp, eid: eid.into(), prop: prop.into(), new: w["new"].clone() }); }
        }
        for (eid, py, writer, stamp) in py_writes { self.pack_py(ts, &eid, &py, &writer, &stamp); }
        // `retire = true` (any writer): the entity leaves the engine and the store; what read it recalculates. Derived, so never journalled.
        // A parent owns its children by the colon path: retiring `A:1` retires `A:1:x` and `A:1:x:y` (not `A:10`).
        let retired = std::mem::take(&mut self.eng().1.retired);
        let mut packs_retired: Vec<String> = vec![];
        let mut namespaces: Vec<String> = vec![];
        for eid in &retired {
            // a Pack entity retired (`retire = true`, or `Pack:<name> = None`) UNLOADS the pack: its definitions leave and the values its getters left are cleared (the layer below shows again)
            if let Some(name) = eid.strip_prefix(PACK_PREFIX).filter(|n| !n.is_empty()) {
                { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.remove_pack_clean(core, &NullHost, name, ts, seq); }
                self.refusals.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
                self.packs_dirty.store(true, Ordering::SeqCst);
                packs_retired.push(name.to_string());
            }
            let below = format!("{eid}:");
            let above = prefix_end(&below);
            { let mut g = self.eng(); let cls = class_of_eid(eid); if g.0.is_mapped(&cls) { g.0.vectors.remove_tree(&cls, eid); } }   // a retired entity's vector leaves the store, loaded or not
            // a retired `Vm:<ns>` takes the whole namespace `<ns>::` with it (docs/graph-link.md, section 2)
            let ns = Core::namespace_of_vm(eid);
            if let Some(n) = &ns { let mut g = self.eng(); let (core, f, _) = &mut *g; f.link_forget(core, n); namespaces.push(n.clone()); }
            let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
            self.exec(&db, &retire_delete_sql(ROWS), params![eid, below, above]);
            self.exec(&db, &retire_delete_sql(VECTORS), params![eid, below, above]);   // its vector leaves the table (the engine's store dropped it with the entity)
            if let Some(n) = &ns { self.exec(&db, &namespace_delete_sql(ROWS), params![n, prefix_end(n)]); }
        }
        crate::gauge!("retired_batch", retired.len());
        if !retired.is_empty() {
            // what the retired entities own, found and dropped with ONE pass over each table, not one per entity (a seat that retires hundreds at once froze on the passes)
            let set: std::collections::HashSet<&str> = retired.iter().map(|e| e.as_str()).collect();
            let gone = |k: &str| -> bool {
                if set.contains(k) || namespaces.iter().any(|n| k.starts_with(n.as_str())) { return true; }
                let mut s = k;
                while let Some(i) = s.rfind(':') { s = &s[..i]; if set.contains(s) { return true; } }
                false
            };
            if let Some(m) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { m.retain(|k, _| !gone(k)); }   // a retired row is not written back
            let doomed: Vec<String> = { crate::span!("retire_scan"); let mut g = self.eng(); crate::gauge!("docs", g.0.docs.len());
                g.0.unloaded.retain(|k, _| !gone(k)); g.0.evicted.retain(|k, _| !gone(k));   // a stored child that was never loaded is deleted with the rest, and does not wait to load
                g.0.docs.keys().filter(|k| gone(k)).cloned().collect() };
            let mut g = self.eng(); let (core, f, seq) = &mut *g; f.remove_many(core, &NullHost, &doomed, ts, seq);
        }
        let any = any || !retired.is_empty();
        // THE MEMORY POLICY (docs/cliffvm.md, "Unload"): over the memory budget, the coldest loaded entities leave the engine, their rows kept. The VM's own: nothing a pack or
        // the model writes names an entity to evict. Not journalled, changes no value.
        { crate::span!("evict"); self.evict_under_pressure(); }
        // THE COLLECTOR (docs/cliffvm.md, "Garbage collection"): the virtual entities nothing holds any more leave the engine at the end of the round. Removing them
        // is a round of its own (what read them recalculates), which drains again.
        let dead = { crate::span!("gc_dead"); let g = self.eng(); g.0.gc_dead() };
        crate::gauge!("dead_batch", dead.len());
        let any = any || !dead.is_empty();
        if !dead.is_empty() { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.remove_many(core, &NullHost, &dead, ts, seq); for d in &dead { core.note_collected(d); } }
        if !dead.is_empty() { self.drain_apply(); }
        // THE REACTIONS of a model's write (docs/cliffvm.md, "The return entity"): each door write is a Request `mc_done` by the setter `mcp-write`; the derived
        // writes of the same round are what it caused. The list goes back on that Request as `reactions` (a derived write, never journalled; a replay drains the same way).
        packs_retired.extend(packs_emptied);   // an empty text unloads the pack too (pack_text), and the reply says so
        let reactions = self.pack_reactions(reactions, &packs_written, &packs_retired);
        let any = any || !reactions.is_empty();
        for (req, list) in reactions { self.inject_write(ts, &req, "reactions", list, "reactions", &stamp_writer("reactions")); }
        // SIGNAL: a getter that BECAME uncovered (lost its last reader) at this drain's pack changes — its current value is now unhandled
        { let mut g = self.eng(); let (core, f, _) = &mut *g; f.flush_uncovered_signals(core); }
        if self.packs_dirty.swap(false, Ordering::SeqCst) { self.eng().0.log.note(""); self.refresh_packs(); self.load_new_residents(); return true; }
        any
    }

    /// THE MEMORY POLICY (docs/cliffvm.md, "Unload"), run at the end of every drain (so within a long cascade too, like an import) while a memory budget AND a batch are
    /// set (the boot facts; with either unset nothing is ever evicted). Pressure = the resident size (`process_rss`, or a test's injected reading) at or over `unload_hard` x
    /// budget (the budget itself when unset), or over `unload_soft` x budget (no soft line when unset). Under pressure ONE pass: the `unload_batch` coldest loaded entities
    /// leave, coldest = the smallest touch clock (`Ent::touched`: bumped by every read, write and load), so the least recently used or written. Candidates are only stored
    /// entities that may leave: never a RESIDENT or VIRTUAL class, never one with a running effect, never one a live virtual entity holds by `$ref` (`Core::pinned_reason`
    /// and `held_by_virtual`). The rows are written first (the store is written through, but a reload in this very transaction must read the row as it is), then the whole
    /// batch goes with ONE pass over the field's bookkeeping (`Fields::unload_many`: the entity and what the field remembers of it). -> whether any left.
    fn evict_under_pressure(&self) -> bool {
        let cfg = self.memory.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (Some(mb), Some(batch)) = (cfg.budget_mb, cfg.batch) else { return false };
        if batch == 0 { return false; }
        let rss = match &*self.rss_reading.lock().unwrap_or_else(|e| e.into_inner()) { Some(f) => f(), None => pressure_bytes(live_bytes(), process_rss()) };
        let Some(rss) = rss else { return false };
        let b = (mb << 20) as f64;
        if !(rss as f64 >= b * cfg.hard.unwrap_or(1.0) || cfg.soft.map_or(false, |s| rss as f64 >= b * s)) { return false; }
        let go: Vec<String> = {
            let g = self.eng(); let (core, f, _) = &*g;
            let held = held_by_virtual(core, f);
            let mut cold: Vec<(u64, &String)> = core.docs.iter().filter(|(k, _)| !held.contains(*k) && core.pinned_reason(k).is_none()).map(|(k, e)| (e.touched.load(std::sync::atomic::Ordering::Relaxed), k)).collect();
            let n = (batch as usize).min(cold.len());
            if n == 0 { return false; }
            if n < cold.len() { cold.select_nth_unstable(n - 1); cold.truncate(n); }
            cold.into_iter().map(|(_, k)| k.clone()).collect()
        };
        { let db = self.db.lock().unwrap_or_else(|e| e.into_inner()); self.flush(&db); }
        { let mut g = self.eng(); let (core, f, _) = &mut *g; f.unload_many(core, &go); }
        match &*self.relief.lock().unwrap_or_else(|e| e.into_inner()) { Some(f) => f(), None => give_back_freed_pages() }
        true
    }

    /// For every `mc_done` the door's `mcp-write` setter wrote in this batch: (the Request, the list of what else the engine wrote in the batch: setters' and
    /// getters' writes, each `{eid, prop, new, by, why}`; `why` is the reason of a null). The door's own bookkeeping (Request, Return, Pack entities) and the
    /// write itself are left out.
    fn reactions_of(&self, out: &[J]) -> Vec<(String, J)> {
        let asked: Vec<String> = out.iter().filter(|w| w["prop"] == "mc_done" && w["eid"].as_str().map_or(false, |e| e.starts_with("Request:")) && w["writer"].as_str().map_or(false, |x| x.starts_with("field:"))).filter_map(|w| w["eid"].as_str().map(String::from)).collect();
        if asked.is_empty() { return vec![]; }
        let g = self.eng();
        // a reaction is a REAL change: not a verb slot being consumed (`direct:consumed`, `call-consumed`), and not a birth's silent compute of a getter to none WITHOUT a reason (`rebuild`: none to none; a none that says why stays)
        let derived = |w: &J| w["writer"].as_str().map_or(false, |x| x.starts_with("field:") && x != "field:mcp-write"   // `cliff-run` is the setter that runs a block: what the block writes is a reaction (the Request's own bookkeeping is left out below, by its class)
            && !x.ends_with("consumed"));
        let last = last_of_each(out, &derived);
        let list: Vec<J> = out.iter().enumerate()
            .filter(|(_, w)| derived(w) && w.get("prop").is_some() && w["prop"] != "parents" &&   // the class list is the engine's, not a property the model sees (operator 2026-11-14)
                w["eid"].as_str().map_or(false, |e| !e.starts_with("Request:") && !e.starts_with("Return:") && !e.starts_with(PACK_PREFIX)))
            .filter(|(i, _)| last[*i])   // the last value of each property in the round
            .filter_map(|(_, w)| {
                let (eid, prop) = (w["eid"].as_str().unwrap_or(""), w["prop"].as_str().unwrap_or(""));
                let first = if w["new"].is_null() { g.1.why_chain(&g.0, eid, prop).into_iter().next() } else { None };
                let why = first.as_ref().and_then(|c| c.get("reason").cloned()).unwrap_or(J::Null);
                let why_cls = first.as_ref().and_then(|c| c["reason_ent"].as_str()).and_then(crate::expr::reason_class).map_or(J::Null, J::from);   // an engine reason names its class beside the text
                if w["new"].is_null() && why.is_null() && w["writer"] == "field:rebuild" { return None; }
                // `cls`: the entity's class as `this.cls` reads it (the first of its class list that is not Error; the eid class if it is not listed): exact, not the eid prefix, which is only the birth default (#1143, docs/reply-size.md B2)
                let cls = g.0.docs.get(eid).map(|e| match e.class_names().into_iter().find(|c| !c.eq_ignore_ascii_case(crate::vm::ERROR_CLASS)) { Some(c) if !c.eq_ignore_ascii_case(&e.cls) => c, _ => e.cls.clone() }).unwrap_or_else(|| eid.split(':').next().unwrap_or("").to_string());
                Some(json!({"eid": eid, "prop": prop, "new": w["new"], "by": w["writer"].as_str().unwrap_or("").trim_start_matches("field:"), "why": why, "why_cls": why_cls, "cls": cls}))
            }).collect();
        asked.into_iter().map(|r| (r, J::Array(list.clone()))).collect()
    }

    /// A model-written pack that does not load must not be silent in the write's reply (#1143, the delivery-route incident): for each pack whose `text` was written in
    /// this batch, add the reaction `Pack:<name>.loaded` (new: whether it is active, `why`: the engine's error text, verbatim). The mirror of `loaded`/`error` (refresh_packs)
    /// is a later round, so the reaction is made from the same state it reads. The door's reply words it (door_tools.c1f, `rx_pack`).
    fn pack_reactions(&self, reactions: Vec<(String, J)>, written: &[String], retired: &[String]) -> Vec<(String, J)> {
        if (written.is_empty() && retired.is_empty()) || reactions.is_empty() { return reactions; }
        let extra: Vec<J> = { let g = self.eng();
            let refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
            let mut seen = std::collections::HashSet::new();
            written.iter().filter(|n| seen.insert(n.as_str())).map(|name| {
                let active = g.1.pack_active(name) && !refusals.contains_key(name.as_str());
                let err = refusals.get(name.as_str()).cloned().or_else(|| g.1.pack_errors.get(name.as_str()).cloned());
                json!({"eid": format!("{PACK_PREFIX}{name}"), "prop": "loaded", "new": active, "by": PACK_WRITER, "why": err.map(J::from).unwrap_or(J::Null), "cls": PACK_CLASS})
            }).chain(retired.iter().map(|name| json!({"eid": format!("{PACK_PREFIX}{name}"), "prop": "unloaded", "new": true, "by": PACK_WRITER, "why": J::Null, "cls": PACK_CLASS}))).collect() };
        reactions.into_iter().map(|(r, l)| { let mut v = l.as_array().cloned().unwrap_or_default(); v.extend(extra.iter().cloned()); (r, J::Array(v)) }).collect()
    }

    // ---- Pack entities -----------------------------------------------------------------------------------------------
    /// An OUTSIDE write of `Pack:<name>.privileged` (the host's, the door's person): a grant or a revoke, by that writer. (A setter's own
    /// write is noted by the engine, with the pack that wrote it.)
    fn note_outside_grant(&self, eid: &str, new: &J, writer: &str) {
        let Some(name) = eid.strip_prefix(PACK_PREFIX).filter(|n| !n.is_empty()) else { return };
        self.eng().1.note_grant(name, *new == json!(true), writer);
        self.packs_dirty.store(true, Ordering::SeqCst);
    }

    /// A write to `text` of `Pack:<name>` loads, replaces or (none/empty) removes the pack; the outcome is mirrored at the end of the drain.
    fn pack_text(&self, eid: &str, text: &J) {
        let Some(name) = eid.strip_prefix(PACK_PREFIX).filter(|n| !n.is_empty()) else { return };
        let src = text.as_str().unwrap_or("");
        let mut g = self.eng();
        let (core, f, seq) = &mut *g;
        let mut refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
        if src.trim().is_empty() {
            // the REMOVE side of the closure rule (docs/field-as-derivation.md): a definition other getters read may not be
            // unloaded on its own — refuse and report the transitive dependents; the engine never cascades.
            let deps = f.pack_dependents(name);
            if deps.is_empty() {
                f.remove_pack_clean(core, &NullHost, name, self.now(), seq);        // its getters' values are cleared too
                refusals.remove(name);
            } else {
                refusals.insert(name.to_string(), format!("pack {name}: cannot unload: getters still read what it defines ({})", deps.join(", ")));
            }
        } else {
            // the RELOAD's remove side (docs/field-as-derivation.md): a text that DROPS a getter other getters read is refused
            let deps = f.reload_dependents(name, src);
            if !deps.is_empty() {
                refusals.insert(name.to_string(), format!("pack {name}: cannot reload: getters still read what the new text drops ({})", deps.join(", ")));
            } else {
                match f.set_pack_clean(core, &NullHost, name, src, self.now(), seq) {
                    Ok(()) => { refusals.remove(name); }
                    // a NEW pack waiting for an import stays in the engine and its reason is the engine's (it clears when the import arrives)
                    Err(_) if f.pack_errors.contains_key(name) => { refusals.remove(name); }
                    Err(e) => { refusals.insert(name.to_string(), e); }
                }
            }
        }
        self.mirror_pack(name, &src);
        self.py_dirty.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string());
        self.packs_dirty.store(true, Ordering::SeqCst);
    }

    /// A write to `py` of `Pack:<name>` (docs/python-c1f.md, "A pack as Python"): the Python made c1f is written to `text` by the same writer, as a write to `text` is. A Python the transpiler refuses is
    /// the pack's `error` (the lines of the model's text) and changes nothing else; the engine's refusal of the c1f is told with the lines of the Python.
    fn pack_py(&self, ts: f64, eid: &str, py: &J, writer: &str, stamp: &str) {
        let Some(name) = eid.strip_prefix(PACK_PREFIX).filter(|n| !n.is_empty()) else { return };
        match crate::pyc1f::python_to_c1f(py.as_str().unwrap_or(""), &Default::default()) {
            Ok(o) => {
                self.inject_write(ts, eid, "text", json!(o.c1f), writer, stamp);
                let mut refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(m) = refusals.get_mut(name) { *m = crate::pyc1f::engine_error(m, &o.lines); }
            }
            Err(d) => { self.refusals.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), d.iter().map(crate::pyc1f::render).collect::<Vec<_>>().join("\n")); }
        }
        self.packs_dirty.store(true, Ordering::SeqCst);
    }

    /// Mirror a model-written pack to its file (docs/field-as-derivation.md, "Storage"): `<pack_dir>/<name>.c1f`, or remove it when the text is emptied. Best-effort (a failure is logged, not fatal).
    fn mirror_pack(&self, name: &str, text: &str) {
        let Some(dir) = &self.pack_dir else { return };
        let file = dir.join(format!("{name}.c1f"));
        if text.trim().is_empty() {
            let _ = std::fs::remove_file(&file);
        } else if let Err(e) = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&file, text)) {
            eprintln!("cliffvm: cannot mirror pack {name} to {}: {e}", file.display());
        }
    }

    /// Mirror every Pack entity's state back as DERIVED writes (`trigger:field:pack`, not journalled: a replay loads the same texts again
    /// and derives the same): `loaded`, `error`, `good_text` (the last text that loaded). Only what changed is written.
    fn refresh_packs(&self) {
        let want: Vec<(String, J, J)> = {
            let g = self.eng();
            let refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
            let dirty = std::mem::take(&mut *self.py_dirty.lock().unwrap_or_else(|e| e.into_inner()));
            g.0.docs.iter().filter(|(k, e)| k.starts_with(PACK_PREFIX) && e.cls == PACK_CLASS).map(|(k, e)| {
                let name = &k[PACK_PREFIX.len()..];
                let active = g.1.pack_active(name);
                let err = refusals.get(name).cloned().or_else(|| g.1.pack_errors.get(name).cloned());
                let text = e.props.get("text").cloned().unwrap_or(J::Null);
                let good = if active && !refusals.contains_key(name) { text } else { e.props.get("good_text").cloned().unwrap_or(J::Null) };
                let by = g.1.granted_by(name).map(|b| json!(b)).unwrap_or(J::Null);
                // `py`: the pack that runs as Python, again when its text was written, and for an entity with no text (a folder pack) whenever it differs
                let shown = if dirty.contains(name) || !e.props.contains_key("text") { g.1.pack_source(name).map(str::to_string).or_else(|| e.props.get("text").and_then(|t| t.as_str()).map(str::to_string)) } else { None };
                let py = shown.and_then(|c| crate::pyc1f::c1f_to_python(&c).ok()).map(J::from);
                (k.clone(), json!(active), json!({"error": err.map(J::from).unwrap_or(J::Null), "good_text": good, "granted_by": by, "py": py}))
            }).collect()
        };
        let ts = self.now();
        for (eid, loaded, rest) in want {
            let set = |prop: &str, v: J| {
                let cur = self.get(&eid, prop);
                if cur != v { self.inject_write(ts, &eid, prop, v, PACK_WRITER, &stamp_writer(PACK_WRITER)); }
            };
            set("loaded", loaded);
            set("error", rest["error"].clone());
            set("good_text", rest["good_text"].clone());
            if !rest["py"].is_null() { set("py", rest["py"].clone()); }
            set("granted_by", rest["granted_by"].clone());      // who wrote the grant, from the engine: never from the pack's own text
        }
    }

    /// Start-up under DERIVATION (docs/field-as-derivation.md, "Storage"): the model's packs are FILES (`<pack_dir>/*.c1f`). Each is loaded by its file stem, in name order, on top of the
    /// shipped packs (`--root`). The shipped packs win by load order; a model pack may IMPORT them. -> the names that loaded.
    pub fn load_pack_dir(&self) -> Vec<String> {
        let Some(dir) = &self.pack_dir else { return vec![] };
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "c1f")).collect()).unwrap_or_default();
        files.sort();
        let mut names = vec![];
        for p in files {
            let Some(name) = p.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).map(str::to_string) else { continue };
            if let Ok(text) = std::fs::read_to_string(&p) {
                let _ = self.load_pack(&name, &text);
                // birth the `Pack:<name>` ENTITY too (the door's write path does; the boot path must, or the model cannot see/manage the packs it wrote before the last restart): `refresh_packs`
                // mirrors `.state`/`.error`/`.good_text` back on the next drain, so `entity_query kind:Pack` lists them.
                let mut props = Map::new();
                props.insert("text".into(), json!(text));
                self.born(&format!("{PACK_PREFIX}{name}"), PACK_CLASS, props, "host:boot");
                names.push(name);
            }
        }
        names
    }

    /// Start-up: every stored `Pack:*` row loads (name order) from its `text`, else from `good_text` (the error stays shown). The rows
    /// arrive in the engine as they are (no rewrite, no journal: they were journalled when written). -> the names that loaded.
    pub fn load_stored_packs(&self) -> Vec<String> {
        let rows: Vec<(String, Map<String, J>)> = self.rows_of_classes(&[PACK_CLASS]).into_iter()
            .filter(|(k, v)| k.starts_with(PACK_PREFIX) && v["cls"] == json!(PACK_CLASS))
            .map(|(k, v)| (k, v["props"].as_object().cloned().unwrap_or_default())).collect();
        let now = self.now();
        let mut names = vec![];
        for (eid, props) in rows {
            { let mut g = self.eng(); let (core, f, _) = &mut *g; f.arrive(core, eid.clone(), PACK_CLASS.into(), props.clone(), now); }
            let name = eid[PACK_PREFIX.len()..].to_string();
            if props.get("privileged") == Some(&json!(true)) {      // a stored grant is read back (the grant is by name)
                let by = props.get("granted_by").and_then(|b| b.as_str()).unwrap_or("stored").to_string();
                self.eng().1.note_grant(&name, true, &by);
            }
            // a Pack entity with NO text (a grant for a pack loaded from a file) does not remove that pack: only a written empty text does
            let Some(text) = props.get("text").cloned() else { names.push(name); continue };
            self.pack_text(&eid, &text);
            let refused = self.refusals.lock().unwrap_or_else(|e| e.into_inner()).get(&name).cloned();
            if let (Some(why), Some(good)) = (refused, props.get("good_text").and_then(|g| g.as_str())) {
                if self.eng().1.set_pack(&name, good).is_ok() { self.refusals.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone(), why); }
            }
            names.push(name);
        }
        names
    }

    /// Start-up, after the packs: the RESIDENT classes' rows arrive in the engine (their class, their props, the `parents` stamp among them), so what the model wrote
    /// (a banner line, a message) outlives the process; every other stored row of a LAZY class is only NOTED (`Core::unloaded`: eid -> class) and loads
    /// when something refers to it (`fault_wanted`, `Fields::ensure`) or in the background (`warm_step`). A VIRTUAL class's row (an older run stored it) is neither. The rows
    /// come back as they are, with one exception: a prop a GETTER wrote (`trigger:field:getter:*`, `trigger:field:rebuild`) is not read back: the rebuild that follows
    /// computes it again from the restored inputs, so a getter that changed since the row was stored shows its new value. No setter runs and nothing is journalled or
    /// rewritten (a restore runs no effects). -> how many entities arrived.
    pub fn load_stored_entities(&self) -> usize {
        let now = self.now();
        let resident: Vec<String> = { let g = self.eng(); g.1.classes_with(crate::fields::Storage::Resident) };
        let mut n = 0;
        for (eid, row, updated) in self.rows_with_updated(&resident.iter().map(|s| s.as_str()).collect::<Vec<_>>()) {
            let cls = row["cls"].as_str().unwrap_or("").to_string();
            if cls.is_empty() || cls == PACK_CLASS { continue; }
            let mut g = self.eng(); let (core, f, _) = &mut *g;
            core.updated.insert(eid.clone(), updated);
            if let Some(b) = row["born_by"].as_str() { core.born_by.insert(eid.clone(), b.to_string()); }
            f.arrive(core, eid.clone(), cls, restore_props(&row), now);
            if let Some(t) = row["changed"].as_object() { core.set_changed(&eid, t); }
            n += 1;
        }
        self.note_unloaded();
        self.start_warm();
        n
    }

    /// Every stored row that is neither loaded, nor of a VIRTUAL class, nor a Pack: noted as unloaded (eid -> class). A covering index answers it (no body is read).
    fn note_unloaded(&self) {
        let rows: Vec<(String, String)> = {
            let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
            self.flush(&db);
            let mut st = db.prepare(&format!("SELECT k, cls FROM {ROWS} INDEXED BY c_field_cls")).expect("rows");
            st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).expect("rows").filter_map(|r| r.ok()).collect()
        };
        let mut g = self.eng(); let (core, f, _) = &mut *g;
        for (eid, cls) in rows {
            if cls.is_empty() || cls == PACK_CLASS || f.storage_of(&cls) != crate::fields::Storage::Lazy || core.docs.contains_key(&eid) { continue; }
            core.unloaded.insert(eid, cls);
        }
    }

    /// The warm boot's queue: the newest-`updated` unloaded rows, up to the `warm_rows` budget (the index on `updated` is covering: no body is read).
    fn start_warm(&self) {
        let budget = self.warm_rows.load(Ordering::SeqCst);
        let mut q = std::collections::VecDeque::new();
        if budget > 0 {
            let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let g = self.eng();
            let mut st = db.prepare(&format!("SELECT k FROM {ROWS} INDEXED BY c_field_updated ORDER BY updated DESC")).expect("rows");
            let mut rows = st.query([]).expect("rows");
            while let Ok(Some(r)) = rows.next() {
                let k: String = r.get(0).unwrap_or_default();
                if g.0.unloaded.contains_key(&k) { q.push_back(k); if q.len() >= budget { break; } }
            }
        }
        *self.warm.lock().unwrap_or_else(|e| e.into_inner()) = q;
    }

    /// The host holds this entity itself (the collector never takes it): the boot's own state, `Boot:seat`, and the boot plan's steps. Call it BEFORE the entity is born.
    pub fn hold(&self, eid: &str) { self.eng().0.host_held.insert(eid.to_string()); }

    /// The memory policy's configuration (the boot facts `memory_budget_mb`, `unload_soft`, `unload_hard`, `unload_batch`; none has a default number).
    pub fn set_memory(&self, c: MemoryConfig) { *self.memory.lock().unwrap_or_else(|e| e.into_inner()) = c; }
    /// A test's own resident-size reading, consulted by the policy in place of the process's (`cli.rs` reads it from the env var `MEMBRANE_TEST_RSS`).
    pub fn set_rss_reading(&self, r: RssReading) { *self.rss_reading.lock().unwrap_or_else(|e| e.into_inner()) = Some(r); }
    /// Record what each setter run reads and writes (docs/waves.md, 5c): off by default, and then the engine does nothing more.
    pub fn set_record_setters(&self, on: bool) { let mut g = self.eng(); g.1.record_setters = on; if !on { g.1.setter_records.clear(); g.1.getter_records.clear(); } }
    /// The records made since the last call, in the order the setters ran.
    pub fn take_setter_records(&self) -> Vec<crate::fields::SetterRecord> { std::mem::take(&mut self.eng().1.setter_records) }
    /// PARALLEL GETTERS (docs/waves.md, 5e): evaluate the dirty getters behind the one the engine takes on `threads` threads, ahead of their turn, and use an evaluation only if nothing it read changed (see `Fields::spec_valid`);
    /// `min_us`: only when the batch is expected to take that long. 1 thread = off, and then the engine is the serial one.
    pub fn set_getter_threads(&self, threads: usize, min_us: u64) { let mut g = self.eng(); g.1.getter_threads = threads.max(1); g.1.prefetch_min_us = min_us; }
    /// (evaluations made ahead, used, dropped as stale)
    pub fn parallel_stats(&self) -> (u64, u64, u64) { self.eng().1.spec_stats }
    /// The getter computes recorded since the last call (the same switch), in the order they ran.
    pub fn take_getter_records(&self) -> Vec<crate::fields::GetterRecord> { std::mem::take(&mut self.eng().1.getter_records) }
    /// What an eviction pass does with what it freed (tests count the calls; the default is `give_back_freed_pages`).
    pub fn set_relief(&self, r: Relief) { *self.relief.lock().unwrap_or_else(|e| e.into_inner()) = Some(r); }

    /// The boot fact `warm_rows`: how many lazy rows load in the background after start (newest `updated` first). Set before `load_stored_entities`.
    pub fn set_warm_rows(&self, n: usize) { self.warm_rows.store(n, Ordering::SeqCst); }

    /// One slice of the warm boot: load queued rows until `WARM_SLICE_ROWS` or `WARM_SLICE_MS`, then let the loop answer the door. -> whether more is waiting.
    pub fn warm_step(&self) -> bool {
        let t = std::time::Instant::now();
        let mut done = 0;
        let mut loaded = false;
        while done < WARM_SLICE_ROWS && t.elapsed() < Duration::from_millis(WARM_SLICE_MS) {
            let Some(eid) = self.warm.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { break };
            done += 1;
            let now = self.now();
            let mut g = self.eng(); let (core, f, _) = &mut *g;
            loaded |= f.ensure(core, &eid, now);
        }
        if loaded { self.settle_loaded(); }
        !self.warm.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Load every stored row now (what a restore did before there were lazy classes): for tools and tests that want the whole store in the engine.
    pub fn load_everything(&self) -> usize {
        let now = self.now();
        let eids: Vec<String> = { let g = self.eng(); g.0.unloaded.keys().cloned().collect() };
        let mut n = 0;
        for e in eids { let mut g = self.eng(); let (core, f, _) = &mut *g; if f.ensure(core, &e, now) { n += 1; } }
        self.settle_loaded();
        n
    }

    /// How many stored entities are not loaded (lazy classes).
    pub fn unloaded_count(&self) -> usize { self.eng().0.unloaded.len() }

    /// A class a runtime pack just declared RESIDENT loads its stored rows now (it is "always loaded").
    fn load_new_residents(&self) {
        let now = self.now();
        let eids: Vec<String> = { let g = self.eng(); let (core, f, _) = &*g; core.unloaded.iter().filter(|(_, c)| f.storage_of(c) == crate::fields::Storage::Resident).map(|(e, _)| e.clone()).collect() };
        for e in eids { let mut g = self.eng(); let (core, f, _) = &mut *g; f.ensure(core, &e, now); }
        self.settle_loaded();
    }

    /// Rows were loaded: their getters (dirty since the arrival) are computed, and what the engine made of them is stored.
    fn settle_loaded(&self) {
        let _t = self.txn();
        let now = self.now();
        { let mut g = self.eng(); let (core, f, seq) = &mut *g; f.settle(core, &NullHost, now, seq); }
        self.drain_apply();
    }

    /// What the engine looked for and did not find, though the store has it (`Core::wanted`): load those rows, let what read them recompute, until nothing more is asked.
    fn fault_wanted(&self) {
        for _ in 0..64 {
            let now = self.now();
            let mut g = self.eng();
            let (core, f, seq) = &mut *g;
            let any = core.fault_now() || !core.arrived.is_empty();
            if !any { return; }
            f.complete_arrivals(core, now);
            f.settle(core, &NullHost, now, seq);
        }
    }

    /// An OUTSIDE write or birth of an entity the store has and the engine has not (a lazy class): it loads first, so the write is made on what is stored.
    fn ensure_loaded(&self, eid: &str, ts: f64) {
        let mut g = self.eng(); let (core, f, _) = &mut *g;
        f.ensure(core, eid, ts);
    }

    /// The rows of the given classes, in key order (the `cls` index: no other row is read).
    fn rows_of_classes(&self, classes: &[&str]) -> std::collections::BTreeMap<String, J> {
        self.rows_with_updated(classes).into_iter().map(|(k, v, _)| (k, v)).collect()
    }

    fn rows_with_updated(&self, classes: &[&str]) -> Vec<(String, J, f64)> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.flush(&db);
        let mut out = vec![];
        for c in classes {
            let mut st = db.prepare(&format!("SELECT k, body, updated FROM {ROWS} WHERE cls = ?1")).expect("rows");
            for r in st.query_map(params![c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, f64>(2)?))).expect("rows").filter_map(|r| r.ok()) {
                out.push((r.0, serde_json::from_str(&r.1).unwrap_or(J::Null), r.2));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    // ---- the store ---------------------------------------------------------------------------------------------------
    /// Every write to the store goes through here: outside a transaction a statement commits (and syncs) by itself, which is counted.
    fn exec(&self, db: &Connection, sql: &str, p: impl rusqlite::Params) {
        let _ = db.execute(sql, p);
        self.wrote.store(true, Ordering::SeqCst);
        if self.depth.load(Ordering::SeqCst) == 0 { self.commits.fetch_add(1, Ordering::SeqCst); }
    }

    /// How many times the host has committed to the store (a transaction counts once, a statement outside one counts itself).
    /// A pragma of the store's connection, as text (tests and `doctor`-style checks: journal_mode, synchronous).
    pub fn store_pragma(&self, name: &str) -> String {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, rusqlite::types::Value>(0)).map(|v| match v { rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Integer(i) => i.to_string(), o => format!("{o:?}") }).unwrap_or_default()
    }
    pub fn store_commits(&self) -> usize { self.commits.load(Ordering::SeqCst) }

    /// Open a transaction (a nested one joins the outer one): the host's writes of a round are ONE commit, and a row it changes is written once.
    pub fn txn(&self) -> Txn<'_> {
        if self.depth.fetch_add(1, Ordering::SeqCst) == 0 {
            let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = db.execute_batch("BEGIN");
            *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(Default::default());
        }
        Txn { h: self }
    }

    fn end_txn(&self) {
        if self.depth.load(Ordering::SeqCst) != 1 { self.depth.fetch_sub(1, Ordering::SeqCst); return; }
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.flush(&db);   // still inside: the statements it runs are the transaction's
        self.depth.fetch_sub(1, Ordering::SeqCst);
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if self.wrote.swap(false, Ordering::SeqCst) { let _ = db.execute_batch("COMMIT"); self.commits.fetch_add(1, Ordering::SeqCst); }
        else { let _ = db.execute_batch("ROLLBACK"); }
    }

    /// Write back the rows the open transaction changed.
    fn flush(&self, db: &Connection) {
        let dirty: Vec<(String, (String, Map<String, J>, Map<String, J>), f64, Option<String>, Map<String, J>)> = {
            let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let Some(m) = g.as_mut() else { return };
            m.iter_mut().filter(|(_, p)| p.dirty).filter_map(|(k, p)| { p.dirty = false; p.row.clone().map(|r| (k.clone(), r, p.updated, p.by.clone(), p.changed.clone())) }).collect()
        };
        for (eid, (cls, p, w), updated, by, changed) in dirty { self.write_row(db, &eid, &cls, &p, &w, &changed, updated, by.as_deref()); }
    }

    fn write_row(&self, db: &Connection, eid: &str, cls: &str, props: &Map<String, J>, writers: &Map<String, J>, changed: &Map<String, J>, updated: f64, by: Option<&str>) {
        let mut body = json!({"cls": cls, "props": props, "writers": writers});
        if !changed.is_empty() { body["changed"] = J::Object(changed.clone()); }   // the time each property last changed (`<entity>.updated_<prop>`); a row of an older seat has none
        if let Some(b) = by { body["born_by"] = json!(b); }   // one string, only for an entity that has a cause
        let body = body.to_string();
        // the row, its class and the time of the write are ONE statement of the write's own transaction
        self.exec(db, &format!("INSERT INTO {ROWS} (k, body, cls, updated) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(k) DO UPDATE SET body = excluded.body, cls = excluded.cls, updated = excluded.updated"), params![eid, body, cls, updated]);
    }

    /// Make sure the open transaction has the row of `eid` (read from the store once, parsed once).
    fn load(&self, db: &Connection, eid: &str) {
        if self.pending.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(true, |m| m.contains_key(eid)) { return; }
        let got: Option<(String, f64)> = db.query_row(&format!("SELECT body, updated FROM {ROWS} WHERE k = ?"), params![eid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
        let updated = got.as_ref().map_or(0.0, |g| g.1);
        let body = got.map(|g| g.0);
        let parsed = body.and_then(|b| serde_json::from_str::<J>(&b).ok());
        let by = parsed.as_ref().and_then(|j| j["born_by"].as_str().map(String::from));
        let changed = parsed.as_ref().and_then(|j| j["changed"].as_object().cloned()).unwrap_or_default();
        let row = parsed.map(|j| (j["cls"].as_str().unwrap_or("").to_string(), j["props"].as_object().cloned().unwrap_or_default(), j["writers"].as_object().cloned().unwrap_or_default()));
        if let Some(m) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { m.insert(eid.into(), Pending { row, dirty: false, updated, by, changed }); }
    }

    fn store_born(&self, eid: &str, cls: &str, props: &Map<String, J>, stamp: &str, by: Option<&str>) {
        let ts = self.stamp_ts();
        if self.storage_of(cls) == crate::fields::Storage::Virtual { self.eng().0.updated.insert(eid.to_string(), ts); return; }   // RAM only: no row, but it has its `updated`
        if self.derivation && cls != PACK_CLASS { self.eng().0.updated.insert(eid.to_string(), ts); return; }   // derivation: only Packs persist (docs/field-as-derivation.md)
        let _t = self.txn();
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.load(&db, eid);
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = g.as_mut().and_then(|m| m.get_mut(eid)) else { return };
        let created = slot.row.is_none();
        if created { if let Some(b) = by { slot.by = Some(b.to_string()); } }
        let (c, p, w) = slot.row.get_or_insert_with(|| (cls.to_string(), Map::new(), Map::new()));
        let mut changed = slot.dirty || created || c != cls;
        let mut wrote = created || c != cls;
        *c = cls.to_string();
        for (k, v) in props {
            if p.get(k) != Some(v) || w.get(k).and_then(|x| x.as_str()) != Some(stamp) {
                changed = true; wrote = true;
                if p.get(k) != Some(v) { slot.changed.insert(k.clone(), json!(ts)); }
                p.insert(k.clone(), v.clone()); w.insert(k.clone(), json!(stamp));
            }
        }
        slot.dirty = changed;   // nothing that differs: the row is not written
        if wrote { slot.updated = ts; }
        drop(g); drop(db);   // the engine's lock is never taken under the store's (the loader takes the store's under the engine's)
        if wrote { self.eng().0.updated.insert(eid.to_string(), ts); }
    }

    /// One property of a row, with the writer that wrote it; a `null` removes it (as a getter's none leaves it absent). A write that changes
    /// nothing (the same value, the same writer or another derived one) leaves the store alone.
    fn store_prop(&self, eid: &str, cls: Option<&str>, prop: &str, new: &J, stamp: &str) {
        let _t = self.txn();
        let known = self.eng().0.docs.get(eid).map(|e| e.cls.clone());
        let ts = self.stamp_ts();
        if self.storage_of(known.as_deref().or(cls).unwrap_or("")) == crate::fields::Storage::Virtual { self.eng().0.updated.insert(eid.to_string(), ts); return; }   // RAM only: no row, but it has its `updated`
        // A GETTER's value is the cache (ephemeral): held in memory, handled as before (not a port value)
        if is_getter_write(stamp) { self.drop_stored_getter(eid, prop); self.eng().0.updated.insert(eid.to_string(), ts); return; }
        if self.derivation && known.as_deref().or(cls).unwrap_or("") != PACK_CLASS {
            // derivation: a non-Pack OUTSIDE/derived value does not persist — it goes to the PORT store (the entity holds no graph cell)
            let mut g = self.eng();
            let (core, f, _) = &mut *g;
            core.engine_values.entry(eid.to_string()).or_default().insert(prop.to_string(), new.clone());
            core.log.note(eid);
            f.register_engine_prop(prop);
            return;
        }
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.load(&db, eid);
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = g.as_mut().and_then(|m| m.get_mut(eid)) else { return };
        if slot.row.is_none() {
            let Some(c) = cls.map(String::from).or(known) else { return };
            slot.row = Some((c, Map::new(), Map::new()));
            slot.dirty = true;
        }
        let (_, p, w) = slot.row.as_mut().unwrap();
        let same_value = match p.get(prop) { Some(v) => v == new, None => new.is_null() };
        // the same value from the same writer, or from another derived writer (a getter's value stored by a rebuild or a later getter run): nothing to say
        let same_writer = match w.get(prop).and_then(|x| x.as_str()) { Some(o) => o == stamp || (is_getter_write(o) && is_getter_write(stamp)), None => false };
        if same_value && same_writer { return; }
        if new.is_null() { p.remove(prop); } else { p.insert(prop.into(), new.clone()); }
        w.insert(prop.into(), json!(stamp));
        if !same_value { slot.changed.insert(prop.into(), json!(ts)); }
        slot.dirty = true;
        slot.updated = ts;
        drop(g); drop(db);   // the engine's lock is never taken under the store's (the loader takes the store's under the engine's)
        self.eng().0.updated.insert(eid.to_string(), ts);
    }

    /// Takes `prop` out of the stored row of `eid` when an older seat stored it as a getter's value (its writer is a getter's); a row that has no such property is left alone.
    fn drop_stored_getter(&self, eid: &str, prop: &str) {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.load(&db, eid);
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = g.as_mut().and_then(|m| m.get_mut(eid)) else { return };
        let Some((_, p, w)) = slot.row.as_mut() else { return };
        if w.get(prop).and_then(|x| x.as_str()).map_or(false, is_getter_write) { p.remove(prop); w.remove(prop); slot.dirty = true; }
    }

    /// Every stored row: eid -> {cls, props, writers}.
    pub fn rows(&self) -> std::collections::BTreeMap<String, J> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        self.flush(&db);   // what an open transaction changed is in the table before it is read
        let mut st = db.prepare(&format!("SELECT k, body FROM {ROWS} ORDER BY k")).expect("rows");
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).expect("rows").filter_map(|r| r.ok())
            .map(|(k, b)| (k, serde_json::from_str(&b).unwrap_or(J::Null))).collect()
    }

    // ---- the journal -------------------------------------------------------------------------------------------------
    /// Whether the line is about an entity of a VIRTUAL class: not journalled (docs/cliffvm.md, "Storage modes"). A write's class is the engine's entity's, else the eid's.
    fn is_virtual_line(&self, l: &Line) -> bool {
        let cls = match l {
            Line::Born { cls, .. } => cls.clone(),
            Line::Write { eid, .. } => self.eng().0.docs.get(eid).map(|e| e.cls.clone()).unwrap_or_else(|| class_of_eid(eid)),
        };
        self.storage_of(&cls) == crate::fields::Storage::Virtual
    }

    fn journal_push(&self, l: Line) {
        if self.is_virtual_line(&l) { return; }
        let _t = self.txn();
        let mut j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let body = l.to_json().to_string();
        self.exec(&db, &format!("INSERT OR REPLACE INTO {JOURNAL} (k, body) VALUES (?1, ?2)"), params![format!("{:012}", self.journal_next.fetch_add(1, Ordering::SeqCst)), body]);
        // THE IN-MEMORY COPY keeps no huge value: the stored line (c_journal, what a replay reads) is whole, the copy in RAM names its size instead. A query receipt of the history import
        // carries a page of rows (megabytes) and every page was kept here for the life of the process (measured 2026-11-14: ~100 MB of RSS a page). A flagged threshold (JOURNAL_RAM_MAX_BYTES).
        // a compact vector line (an outside write of a MAPPED `v`, ~2.7 KB) is kept out of the copy the same way: only the stored line is whole (nothing reads the copy for it: a replay reads the store)
        let vector_line = matches!(&l, Line::Write { prop, new, .. } if prop == crate::vm::VECTOR_PROP && new.get(crate::vecstore::COMPACT_KEY).is_some());
        let ram_max = JOURNAL_RAM_MAX_BYTES.load(Ordering::SeqCst);
        if (ram_max != 0 && body.len() > ram_max) || vector_line {
            if let Line::Write { ts, writer, eid, prop, .. } = &l { j.push(Line::Write { ts: *ts, writer: writer.clone(), eid: eid.clone(), prop: prop.clone(), new: json!({"elided_bytes": body.len()}) }); return; }
        }
        j.push(l);
    }

    /// The memory breakdown (alloc-stats): (name, entries, bytes) of the engine's and the host's tables, one line.
    #[cfg(feature = "alloc-stats")]
    pub fn mem_line(&self) -> String {
        let mut v = { let g = self.eng(); let mut v = g.0.mem_sizes(); v.extend(g.1.mem_sizes()); if let Some(st) = &g.0.store { v.extend(st.mem_sizes()); } v };
        { let j = self.journal.lock().unwrap_or_else(|e| e.into_inner()); v.push(("host.journal".into(), j.len() as u64, j.iter().map(|l| crate::alloc_stats::jsize(&l.to_json())).sum())); }
        { let p = self.pending.lock().unwrap_or_else(|e| e.into_inner()); v.push(("host.pending".into(), p.as_ref().map(|m| m.len()).unwrap_or(0) as u64, p.as_ref().map(|m| m.values().map(|x| x.row.as_ref().map(|(a, b, c)| a.len() as u64 + b.iter().chain(c.iter()).map(|(k, x)| k.len() as u64 + crate::alloc_stats::jsize(x)).sum::<u64>()).unwrap_or(0)).sum()).unwrap_or(0))); }
        format!("mem-breakdown {}", v.iter().map(|(n, c, b)| format!("{n}={c}/{}", b / 1024)).collect::<Vec<_>>().join(" "))
    }

    pub fn journal(&self) -> Vec<Line> { self.journal.lock().unwrap_or_else(|e| e.into_inner()).clone() }

    /// The journal as the store holds it (what a later process replays).
    pub fn journal_stored(&self) -> Result<Vec<Line>, String> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = db.prepare(&format!("SELECT body FROM {JOURNAL} ORDER BY k")).map_err(dbe)?;
        let rows: Vec<String> = st.query_map([], |r| r.get(0)).map_err(dbe)?.filter_map(|r| r.ok()).collect();
        rows.iter().map(|b| Line::from_json(&serde_json::from_str::<J>(b).map_err(|e| e.to_string())?)).collect()
    }

    // ---- reading -----------------------------------------------------------------------------------------------------
    /// One property of an entity as the engine holds it (null when it has none). A stored entity that is not loaded (a lazy class) is a REFERENCE like any other: it loads first.
    pub fn get(&self, eid: &str, prop: &str) -> J {
        if eid.len() == crate::stats::ACTIVITY.len() && eid == crate::stats::ACTIVITY { crate::stats::ACT_READ.store(true, Ordering::Relaxed); }   // a read of it is the consumer signal (stats.rs)
        if self.eng().0.unloaded.contains_key(eid) { self.ensure_loaded(eid, self.now()); self.settle_loaded(); }
        if let Some(v) = self.eng().0.docs.get(eid).and_then(|e| e.props.get(prop).cloned()) { return v; }
        if let Some(v) = self.eng().0.engine_values.get(eid).and_then(|m| m.get(prop)).cloned() { return v; }   // an engine-provided port value (docs/field-as-derivation.md)
        self.eng().0.lazy_get(eid, prop).unwrap_or(J::Null)   // a lazy getter is not held: it is evaluated by the read
    }
    /// The props of one entity (a lazy one is loaded first), or None when there is no such entity: what the seat's peer driver publishes for a subscribed node.
    pub fn entity_props(&self, eid: &str) -> Option<Map<String, J>> {
        self.props_reads.fetch_add(1, Ordering::Relaxed);
        if eid.len() == crate::stats::ACTIVITY.len() && eid == crate::stats::ACTIVITY { crate::stats::ACT_READ.store(true, Ordering::Relaxed); }
        if self.eng().0.unloaded.contains_key(eid) { self.ensure_loaded(eid, self.now()); self.settle_loaded(); }
        let g = self.eng();
        let mut p = g.0.docs.get(eid).map(|e| e.props.clone());
        // the engine-provided PORT values of this entity are its cells too (docs/field-as-derivation.md): the LINK publishes them, so a peer sees them
        if let Some(m) = g.0.engine_values.get(eid) { for (k, v) in m.iter() { p.get_or_insert_with(Map::new).insert(k.clone(), v.clone()); } }
        p
    }
    /// Whether an entity exists: loaded, or stored and not loaded yet.
    pub fn exists(&self, eid: &str) -> bool { let e = self.eng(); e.0.docs.contains_key(eid) || e.0.unloaded.contains_key(eid) }
    /// The ids of the LOADED entities that start with `prefix`, sorted (a lazy class that was never referenced may list none: the rule of `instances`).
    /// Is this entity shown to the peers that import the pack: is its OWN class (not a class in `parents`) one an active pack `EXPORT`s?
    pub fn is_exported(&self, eid: &str) -> bool {
        let e = self.eng();
        e.0.docs.get(eid).map(|d| d.cls.as_str()).or_else(|| e.0.unloaded.get(eid).map(String::as_str)).map_or(false, |c| e.1.is_exported_class(c))
    }
    /// Every exported entity, loaded or stored, in order.
    /// A link begins to read the change log (changelog.rs): its reader id.
    pub fn log_open(&self) -> u64 { self.eng().0.log.open() }
    /// What changed since this reader last read, each entity once (the empty id: the exported set may have changed).
    pub fn log_read(&self, reader: u64) -> Vec<String> { self.eng().0.log.read(reader) }
    pub fn log_close(&self, reader: u64) { self.eng().0.log.close(reader) }
    /// The entity's revision on the wire.
    pub fn log_rev(&self, eid: &str) -> f64 { self.eng().0.log.rev(eid) }
    /// (entries held, readers open): what the tests count.
    pub fn log_len(&self) -> (usize, usize) { let g = self.eng(); (g.0.log.len(), g.0.log.readers()) }
    /// How many times `entity_props` was called (a count of work, for the tests).
    pub fn props_reads(&self) -> u64 { self.props_reads.load(Ordering::Relaxed) }
    /// Whether the entity is stored and not loaded (it was evicted, or never referenced): its row is unchanged.
    pub fn is_unloaded(&self, eid: &str) -> bool { let e = self.eng(); !e.0.docs.contains_key(eid) && e.0.unloaded.contains_key(eid) }
    pub fn exported_ids(&self) -> Vec<String> {
        let e = self.eng();
        let mut v: Vec<String> = e.0.docs.iter().map(|(k, d)| (k, d.cls.as_str())).chain(e.0.unloaded.iter().map(|(k, c)| (k, c.as_str()))).filter(|(_, c)| e.1.is_exported_class(c)).map(|(k, _)| k.clone()).collect();
        v.sort(); v.dedup();
        v
    }
    pub fn eids_with_prefix(&self, prefix: &str) -> Vec<String> {
        let mut v: Vec<String> = self.eng().0.docs.keys().filter(|k| k.starts_with(prefix)).cloned().collect();
        v.sort();
        v
    }
    /// The engine's mirror: eid -> {cls, props}.
    pub fn snapshot(&self) -> std::collections::BTreeMap<String, J> {
        self.eng().0.docs.iter().map(|(k, e)| (k.clone(), json!({"cls": e.cls, "props": e.props}))).collect()
    }
    /// THE SIGNAL FEED (docs/field-as-derivation.md): the uncovered getters (the read-graph sinks) that reevaluated, batched, one
    /// entry per getter `{seq, eid, cls, prop, value, by}`. `since` is a seq: the signals after it. COALESCED by `(eid, prop)`: an uncovered
    /// getter is a LATEST-VALUE notification, not a queue, so the feed carries only the NEWEST value per getter -- a peer that (re)subscribes
    /// from 0 (a reconnect, a restart) gets ONE signal per getter, never a value that has since moved on and been sent again. Replaying the
    /// whole log re-queued OLD chat messages on every reactor restart (the "older messages go to the loop" bug).
    pub fn signals(&self, since: i64) -> Vec<J> {
        let mut latest: std::collections::HashMap<(String, String), J> = std::collections::HashMap::new();
        for r in self.eng().1.sink_log.iter() {
            if r["seq"].as_i64().unwrap_or(0) <= since { continue; }
            let k = (r["eid"].as_str().unwrap_or("").to_string(), r["prop"].as_str().unwrap_or("").to_string());
            if latest.get(&k).map_or(true, |cur| cur["seq"].as_i64().unwrap_or(0) < r["seq"].as_i64().unwrap_or(0)) { latest.insert(k, r.clone()); }
        }
        let mut out: Vec<J> = latest.into_values().collect();
        out.sort_by_key(|r| r["seq"].as_i64().unwrap_or(0));
        out
    }
    /// Provide an ENGINE-PROVIDED port value for `(eid, prop)` (docs/field-as-derivation.md, the full rewrite): the value a getter reading
    /// that name returns, in place of an entity data cell. The name joins the engine's vocabulary (the closure treats it as defined).
    /// Drivers and the host call this instead of writing a data property under derive mode.
    pub fn provide(&self, eid: &str, prop: &str, value: J) {
        let mut g = self.eng();
        let (core, f, _) = &mut *g;
        core.engine_values.entry(eid.to_string()).or_default().insert(prop.to_string(), value);
        core.log.note(eid);
        f.register_engine_prop(prop);
    }
    /// Whether the DERIVATION MODE is on (docs/field-as-derivation.md, the full rewrite).
    pub fn derivation(&self) -> bool { self.derivation }
    /// Drop an engine-provided port value (its driver's output is gone).
    pub fn unprovide(&self, eid: &str, prop: &str) {
        let mut g = self.eng();
        if let Some(m) = g.0.engine_values.get_mut(eid) { m.remove(prop); if m.is_empty() { g.0.engine_values.remove(eid); } }
        g.0.log.note(eid);
    }
    pub fn waiter(&self) -> Option<crate::store::Waiter> { self.waiter.clone() }
}

/// The seat tells the field it has started (fields_live.boot_started): the facts first, as properties of `Boot:seat` and then as the
/// whole dict `facts`, the announcement last, so a setter on `started` finds them. All outside writes (`host:boot`).
pub fn boot_started(h: &Host, facts: &Map<String, J>, announce: bool) {
    h.hold("Boot:seat");   // the seat's own state: the boot facts live as long as the run
    if !h.snapshot().contains_key("Boot:seat") {
        let mut p = Map::new();
        p.insert("name".into(), json!("this seat's start"));
        h.born("Boot:seat", "Boot", p, BOOT_WRITER);
    }
    // the boot facts are the engine's own: their names are declared by the engine itself (docs: a write lands on a declared property)
    { let mut g = h.eng(); for k in facts.keys() { g.1.register_engine_prop(k); } }
    for (k, v) in facts { h.write("Boot:seat", k, v.clone(), BOOT_WRITER); }
    let mut whole = h.get("Boot:seat", "facts").as_object().cloned().unwrap_or_default();
    for (k, v) in facts { whole.insert(k.clone(), v.clone()); }
    h.write("Boot:seat", "facts", J::Object(whole), BOOT_WRITER);
    if announce { h.write("Boot:seat", "started", json!(h.now()), BOOT_WRITER); }
}
/// THE ENVIRONMENT (#1143, operator 2026-11-14: "Environment node that holds envvars as its properties"): at the start the host writes ONE entity, `Environment:host`, whose PROPERTIES ARE the
/// environment variables (property name = variable name; a variable that is not set is absent). A STORED entity (class `Environment`, RESIDENT, declared by the pack `environment`), written by a
/// JOURNALLED outside write (`host:environment`), so a replay shows the value the boot saw. THE SECRET RULE: only the names of `ENV_DEFAULT_ALLOW` (plus the launch fact `env_allow`) carry their
/// value; a variable whose name holds KEY, TOKEN, SECRET, PASSWORD, PASSWD or CREDENTIAL (any case) is published as the fixed text `set` when it is set and non-empty, never its value; every other variable is absent.
pub const ENV_WRITER: &str = "host:environment";
pub const ENV_ENTITY: &str = "Environment:host";
pub const ENV_SET: &str = "set";
pub const ENV_DEFAULT_ALLOW: [&str; 8] = ["HOME", "USER", "LANG", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "MEMBRANE_DATA_DIR", "CLAUDE_BIN", "TMPDIR"];
pub const ENV_SECRET_WORDS: [&str; 6] = ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];
pub fn env_secret_name(name: &str) -> bool { let u = name.to_uppercase(); ENV_SECRET_WORDS.iter().any(|w| u.contains(w)) }

/// The properties of `Environment:host` for this environment and these facts, and the names `env_allow` asked for that the secret rule refused (each as a line that says why; never a value).
pub fn environment_props(facts: &Map<String, J>, env: &[(String, String)]) -> (Map<String, J>, Vec<String>) {
    let asked: Vec<String> = match facts.get("env_allow") {
        Some(J::String(t)) => t.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(String::from).collect(),
        Some(J::Array(a)) => a.iter().filter_map(|v| v.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => vec![],
    };
    let mut refused = vec![];
    let mut allow: Vec<String> = ENV_DEFAULT_ALLOW.iter().map(|s| s.to_string()).collect();
    for n in asked {
        if env_secret_name(&n) { refused.push(format!("env_allow: {n} is refused: a name with KEY, TOKEN, SECRET, PASSWORD, PASSWD or CREDENTIAL in it never carries its value (the environment shows only that it is set)")); }
        else { allow.push(n); }
    }
    let mut out = Map::new();
    for (k, v) in env {
        if v.is_empty() { continue; }
        if env_secret_name(k) { out.insert(k.clone(), json!(ENV_SET)); }
        else if allow.contains(k) { out.insert(k.clone(), json!(v)); }
    }
    (out, refused)
}

/// Write `Environment:host` (a quiet host whose packs do not declare the class writes nothing). A property of an earlier run's row that this environment no longer has is cleared (journalled).
/// -> the refusal lines for the caller to say.
pub fn boot_environment(h: &Host, facts: &Map<String, J>, env: &[(String, String)]) -> Vec<String> {
    if !h.eng().1.owns_class("Environment") { return vec![]; }
    let (props, refused) = environment_props(facts, env);
    if !h.snapshot().contains_key(ENV_ENTITY) { h.born(ENV_ENTITY, "Environment", Map::new(), ENV_WRITER); }
    let old: Vec<String> = h.snapshot().get(ENV_ENTITY).and_then(|e| e["props"].as_object().map(|p| p.keys().cloned().collect())).unwrap_or_default();
    // a property a getter of the class owns is the getter's, not a variable's: never cleared, never stored over
    let owned = |k: &str| h.eng().1.has_getter("Environment", k);
    for k in old { if k != "parents" && !props.contains_key(&k) && !owned(&k) { h.write(ENV_ENTITY, &k, J::Null, ENV_WRITER); } }
    for (k, v) in &props { if !owned(k) { h.write(ENV_ENTITY, k, v.clone(), ENV_WRITER); } }
    refused
}
