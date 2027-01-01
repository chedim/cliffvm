//! The VM core (ch.py `VM`), native: a mirror of the field kept from its writes, the triggers'
//! specs (validated by Python's `_validate`), the changed-trigger index, WHERE bindings, WHEN
//! watchers with their per-binding state, and the loop rule.
//!
//! The drain is RESUMABLE: `step` runs until the next firing and returns it; the host applies it
//! (a store write, which comes back here through `hear`) and calls `step` again. So a later trigger
//! on the same write reads what an earlier one just wrote, exactly as in ch.py.
//!
//! Lookups that follow the store's own spelling rules stay the host's (callbacks): resolving a spec
//! (`resolve` / `resolve_exact`), `dispatches` (night.resolve_method), `vel` and `align`.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{json, Map, Value as J};

use crate::expr::{self, Node, Reason, V};

pub const CLASS: &str = "Trigger";
pub const QUEUE_MAX: usize = 4096;
pub const ANCESTOR_HOPS: usize = 16 * 4; // entities.MultiParentOps.MAX_CHAIN * 4, as night.ancestors

/// An item of a FOR's list: an entity (the loop name is that entity) or a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Item { Ent(String), Val(J) }

pub trait Host: Sync {
    fn resolve(&self, spec: &str) -> Option<String>;
    fn resolve_exact(&self, spec: &str) -> Option<String>;
    fn dispatch(&self, eid: &str, method: &str) -> Option<String>;
    fn vel(&self, eid: &str, now: f64, thr: f64) -> bool;
    fn align(&self, eid: &str, thr: f64) -> bool;
    /// The live store's entity as JSON [cls, props, position | null]; the position only when asked.
    fn live(&self, eid: &str, position: bool) -> Option<String>;
    /// A function a getter calls (`recall(...)`): args and result as JSON. None: no such function here.
    fn call(&self, _f: &str, _args_json: &str) -> Option<Result<String, String>> { None }
    /// A slow function the host runs OFF the engine (`recall`, `rerank`): the job that computes it, or None to call
    /// it in the round (`call`). The getter reads None until the answer lands, like `sql(...)`.
    fn call_later(&self, _f: &str, _args_json: &str, _asker: &str) -> Option<HostJob> { None }
}

/// A host function's answer (JSON), computed on another thread.
pub type HostJob = Box<dyn FnOnce() -> Result<String, String> + Send>;

pub struct Ent {
    pub cls: String,
    pub props: Map<String, J>,
    pub pos: Option<Vec<f64>>,
    /// the touch clock: the value of `Core::clock` at the entity's last read, write or load (RAM only, never stored; `.touched`)
    pub touched: std::sync::atomic::AtomicU64,
}

/// How a class is stored (docs/cliffvm.md, "Storage modes"): its OWN class (the eid's), declared by the pack that owns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage { Lazy, Virtual, Resident }
/// class -> storage mode, ONE table: `Fields::compose` writes it, the core reads it (`.pinned`).
pub type StorageMap = std::sync::Arc<std::sync::RwLock<HashMap<String, Storage>>>;
/// class -> dtype of the MAPPED classes (`MAPPED Vector f16`): ONE table, `Fields::compose` writes it, the core reads it.
/// class -> (its getters' names, its setters' (prop, name)), ONE table: `Fields::compose` writes it, the core reads it (`meta(eid)`).
/// The lazy getters of the field (`X.f lazy getter:`), shared with `Fields`: (class lower-cased, property) -> the folded expression.
pub type LazyMap = std::sync::Arc<Lazy>;
/// The lazy getters' table and the values the CACHED ones keep (`X.f lazy cached getter:`).
#[derive(Default)]
pub struct Lazy { pub table: std::sync::RwLock<HashMap<(String, String), (String, bool)>>, pub cache: std::sync::Mutex<LazyCache> }
/// A kept value of a cached lazy getter, (entity, property) -> (value, the cells it read), and for each cell the entries that read it. A change of a cell drops them (`invalidate`): nothing is recomputed.
#[derive(Default)]
pub struct LazyCache { entries: HashMap<(String, String), (V, Vec<(String, String)>)>, subs: HashMap<(String, String), Vec<(String, String)>> }
impl LazyCache {
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn len(&self) -> usize { self.entries.len() }
    fn get(&self, k: &(String, String)) -> Option<(V, Vec<(String, String)>)> { self.entries.get(k).cloned() }
    fn put(&mut self, k: (String, String), v: V, mut reads: Vec<(String, String)>) {
        self.drop_key(&k);
        reads.sort(); reads.dedup();
        for r in &reads { self.subs.entry(r.clone()).or_default().push(k.clone()); }
        self.entries.insert(k, (v, reads));
    }
    fn drop_key(&mut self, k: &(String, String)) {
        if let Some((_, reads)) = self.entries.remove(k) { for r in reads { if let Some(l) = self.subs.get_mut(&r) { l.retain(|x| x != k); if l.is_empty() { self.subs.remove(&r); } } } }
    }
    /// The cell `r` changed: the entries that read it are dropped.
    pub fn invalidate(&mut self, r: &(String, String)) {
        if self.entries.is_empty() { return; }
        if let Some(ks) = self.subs.get(r).cloned() { for k in ks { self.drop_key(&k); } }
    }
    /// The entity left the engine: what it kept goes with it.
    pub fn forget_entity(&mut self, eid: &str) {
        if self.entries.is_empty() { return; }
        let ks: Vec<(String, String)> = self.entries.keys().filter(|k| k.0 == eid).cloned().collect();
        for k in ks { self.drop_key(&k); }
    }
    /// Many entities left the engine (`unload_many`): drop what they kept in one pass over `entries`.
    pub fn forget_entities(&mut self, eids: &std::collections::HashSet<&str>) {
        if self.entries.is_empty() || eids.is_empty() { return; }
        let ks: Vec<(String, String)> = self.entries.keys().filter(|k| eids.contains(k.0.as_str())).cloned().collect();
        for k in ks { self.drop_key(&k); }
    }
    pub fn clear(&mut self) { self.entries.clear(); self.subs.clear(); }
}
/// The declared verb signatures of the active packs (`VERB` lines), shared with the engine: what `meta(eid)` lists as `verbs`.
pub type VerbsMap = std::sync::Arc<std::sync::RwLock<Vec<crate::syntax::VerbSig>>>;
/// the uncovered getters, `(class, prop)`: shared between `Fields` (which computes them at each compose) and `meta`
pub type PropsMap = std::sync::Arc<std::sync::RwLock<Vec<crate::syntax::PropSig>>>;
pub type UncoveredMap = std::sync::Arc<std::sync::RwLock<std::collections::HashSet<(String, String)>>>;
pub type MembersMap = std::sync::Arc<std::sync::RwLock<HashMap<String, (Vec<String>, Vec<(String, String)>)>>>;
/// E2 (the read path, `structure(cls)`): a class's definitions and the PACK that owns each -- what a model that may only author packs needs to see the graph's shape and ownership.
pub struct Facet { pub owner: String, pub getters: Vec<(String, String)>, pub setters: Vec<(String, String, String)> }
/// The definitions EXPOSED as entities (#1143): `Getter:<Class>:<prop>` / `Setter:<Class>:<prop>:<name>` -> the props they read as (a view over the field's tables, rebuilt by `compose`; never stored).
pub type DefsMap = std::sync::Arc<std::sync::RwLock<std::collections::BTreeMap<String, serde_json::Map<String, J>>>>;
pub type FacetMap = std::sync::Arc<std::sync::RwLock<HashMap<String, Facet>>>;
pub type MappedMap = std::sync::Arc<std::sync::RwLock<HashMap<String, String>>>;

/// The class names of a `parents` value (`cls:<name>` entries, the name after the last colon): a list, or one entry.
pub fn parent_names(parents: &J) -> Vec<String> {
    let name = |p: &J| p.as_str().filter(|s| !s.is_empty()).map(|s| s.rsplit(':').next().unwrap_or("").to_string());
    match parents { J::Array(a) => a.iter().filter_map(name).collect(), p => name(p).into_iter().collect() }
}

/// A BIRTH with its own `parents`: the eid class is the birth default, so it goes first unless the list names it (#1143). No `parents`: nothing
/// is stored, the list is [the eid class]. After the birth the eid class has no standing: a `parents` write is the whole list.
pub fn birth_props(cls: &str, mut props: Map<String, J>) -> Map<String, J> {
    if let Some(ps) = props.get("parents") {
        let names = parent_names(ps);
        if !names.is_empty() && !cls.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(cls)) {
            let mut l = vec![J::String(format!("cls:{}", cls.to_lowercase()))];
            match ps { J::Array(a) => l.extend(a.iter().cloned()), p => l.push(p.clone()) }
            props.insert("parents".into(), J::Array(l));
        }
    }
    props
}

/// The class a failed entity carries (docs/c1f-error.md): the root pack declares it, the VM writes it on top of the class list while `failed` is not empty.
pub const ERROR_CLASS: &str = "Error";

impl Ent {
    /// The reason property `prop` failed with (the entity's `failed` dict), if it did.
    pub fn failure(&self, prop: &str) -> Option<Reason> { self.props.get("failed").and_then(|f| f.as_object()).and_then(|f| f.get(prop)).and_then(Reason::from_json) }
    /// THE CLASS LIST (#1143): the entity's `parents`, nearest first; the eid class (`cls`) only when it has none (the birth default).
    /// The root `Entity` is implicitly last and is not in the list.
    pub fn class_names(&self) -> Vec<String> {
        let l = self.props.get("parents").map(parent_names).unwrap_or_default();
        if l.is_empty() { vec![self.cls.clone()] } else { l }
    }
    /// Is `cls` in the class list (`class_names`)? The same answer, without building the list: `instances(...)` asks it of EVERY loaded entity, and a list of Strings per entity cost
    /// about 5 ms a pass at 30,000 entities (measured 2026-11-14, #1143).
    pub fn in_classes(&self, cls: &str) -> bool { classes_hit(&self.cls, self.props.get("parents"), cls) }
}

/// `Ent::in_classes` on its two inputs, so the `instances` cache can ask it of an entity that is not (or no longer) in `docs`.
fn classes_hit(ent_cls: &str, parents: Option<&J>, cls: &str) -> bool {
    // an entry's name is what follows its last colon: it is `cls` when the entry ENDS with it, after a colon or as the whole entry (no scan for the colon: an entry can be long)
    fn named(p: &J, cls: &str) -> Option<bool> {
        let s = p.as_str().filter(|s| !s.is_empty())?;
        let (n, c) = (s.len(), cls.len());
        Some(n >= c && s.as_bytes()[n - c..].eq_ignore_ascii_case(cls.as_bytes()) && (n == c || s.as_bytes()[n - c - 1] == b':'))
    }
    if cls.contains(':') {
        let l = parents.map(parent_names).unwrap_or_default();
        let l = if l.is_empty() { vec![ent_cls.to_string()] } else { l };
        return l.iter().any(|c| c.eq_ignore_ascii_case(cls));
    }
    let (mut any, mut hit) = (false, false);
    match parents {
        Some(J::Array(a)) => for p in a { if let Some(h) = named(p, cls) { any = true; hit |= h; } },
        Some(p) => if let Some(h) = named(p, cls) { any = true; hit = h; },
        None => {}
    }
    if any { hit } else { ent_cls.eq_ignore_ascii_case(cls) }
}

#[derive(Clone)]
pub struct Spec {
    pub when: Vec<Vec<J>>,
    pub wh: Vec<Vec<J>>,
    pub target: String,
    pub expr: String,
}

pub struct Trig {
    pub eid: String,
    pub spec: Option<Spec>,
    pub mine: bool,
}

#[derive(Clone)]
pub struct Write {
    pub eid: String,
    pub prop: String,
    pub new: J,
    pub old: J,
    pub writer: String,
    pub chain: J,
    pub seq: i64,
}

#[derive(Default, Clone)]
struct St {
    lv: Option<bool>,
    every: Option<f64>,
    stamp: Option<Vec<f64>>,
    within: Option<Vec<String>>,
}

type Binding = Vec<(String, String)>; // var -> eid, sorted by var

#[derive(Default)]
struct Memo {
    isa: HashMap<(String, String), bool>,
    cands: HashMap<String, Vec<String>>,
    disp: HashMap<(String, String), Option<String>>,
}

enum Unit {
    All,               // every binding (a changed trigger on a literal eid)
    Fixed(String),     // the written entity bound to this variable
}

struct Cur {
    w: Option<Write>,  // None: a sweep
    chain: J,
    now: f64,
    trs: Vec<usize>,
    ti: usize,
    units: VecDeque<Unit>,
    binds: VecDeque<Binding>,
    event: bool,
    started: bool,     // the current trigger's units are computed
    memo: Memo,
}

/// The VM-provided, read-only property of every entity: the epoch time of its last write (the host stamps it with the write, in the same row; `Core::updated`).
pub const UPDATED: &str = "updated";
/// The dependency name of `time(<entity>.<prop>)` (the time of the last change of that property's value, `Core::changed`): a getter that calls it reads this cell, and a change of the property marks it.
/// Not a property name (it starts with NUL): nothing stores, writes or reads it by that name.
/// Whether some active pack declares a `ref of <type>` property (a flag so that a read of a text pays nothing otherwise).
pub static REF_PROPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub const PROP_TIME: &str = "\u{0}changed:";
/// The VM-provided, read-only property of every entity: the eid of the CAUSE of its birth (the entity whose setter was running; for a door write, the Request of the call). A constant:
/// set once at the birth, stored with the row (`StoredRow::born_by`), never written, so a getter that reads it is never invalidated by it. An entity with no cause reads as the plain "absent" null.
pub const BORN_BY: &str = "born_by";
/// The names the VM answers itself for every entity: a stored property or a getter of one of these names would be shadowed by the VM's value on every read, so no write stores one
/// and no pack declares a getter of one. -> why, for a refusal.
pub fn vm_provided(prop: &str) -> Option<&'static str> {
    match prop {
        "cls" => Some("the entity's first class"),
        "eid" => Some("the entity's id"),
        UPDATED => Some("the time of the entity's last write"),
        BORN_BY => Some("the entity whose setter was running when the entity was born"),
        PINNED => Some("the reason an entity cannot be unloaded"),
        _ => None,
    }
}
/// The VM rule that charges births: when the entity whose setter creates an entity has a property `births_to` holding an entity id, the created entity's `born_by` is that id
/// (a door call charges what it creates to the chat message it belongs to); with none, the cause is the setter's own entity. An ordinary property, read when the birth happens.
pub const BIRTHS_TO: &str = "births_to";
/// The VM-provided, read-only property of every loaded entity: its place in the TOUCH CLOCK (a counter the core bumps at every read, write and load; RAM only,
/// never stored). The smaller it is, the colder the entity. Reading it (or `updated`, `eid`, `cls`, `pinned`) is no touch. EXCEPTION: an entity that STORES a property
/// named `touched` (the Python-era `Turn.touched`) reads its own: the clock does not shadow a stored value.
pub const TOUCHED: &str = "touched";
/// The VM-provided, read-only property that says why an entity cannot be unloaded: False when it can, else the reason (text, truthy).
pub const PINNED: &str = "pinned";
/// What a read of a collected virtual entity is: a null with this reason.
pub const COLLECTED: &str = "nothing held it";
/// How many collected ids are remembered for that null (a threshold, flagged): older ones read as a plain missing entity.
pub const COLLECTED_KEPT: usize = 4096;

/// A stored row as the restore brings it back: its own class, the properties the engine takes back (a getter's value is computed again), its `updated`.
/// How many times one evaluation is done again after it loaded stored entities it looked for (a chain of references loads one link a time).
const FAULT_RETRIES: usize = 8;

pub struct StoredRow { pub cls: String, pub props: Map<String, J>, pub updated: f64, pub born_by: Option<String>, pub changed: Map<String, J> }
/// Reads one stored row by eid (the host's, from the store): how a LAZY entity loads when a setter writes it (docs/cliffvm.md, "Lazy load").
pub type Loader = Box<dyn Fn(&str) -> Option<StoredRow> + Send + Sync>;

pub struct Core {
    pub docs: crate::fastmap::Map<String, Ent>,
    /// the stored entities that are NOT loaded (a lazy class): eid -> its class. Loaded on first reference: a write loads the row at once (`Fields::ensure`), a read that
    /// finds nothing notes the eid in `wanted` and the host loads it between rounds (`Host::fault_wanted`); `instances` lists only `docs`.
    pub unloaded: HashMap<String, String>,
    /// the entities the engine UNLOADED (`unload`): eid -> (its class, its `parents`), until they load again or are deleted. `instances` lists them with the loaded ones (an eviction is not the pack's business);
    /// a row never loaded in this run is not here (nothing is known of it but its class)
    pub evicted: HashMap<String, (String, Option<J>)>,
    pub wanted: crate::fastmap::Locked<std::collections::BTreeSet<String>>,
    /// THE SETTER READ LOG (docs/waves.md, section 5c): while `rec_on` is set, every read a `View` makes (an attribute, the references, a class test, a `meta`, `instances`) is appended here: `Fields::step` opens
    /// it around a setter when recording is on, and the setter's read set is what it holds. Off, it costs one flag test.
    /// THE MUTATION COUNTER (docs/waves.md, 5e): bumped by every change of the entities (a load, a removal, a property written, a class set). A getter evaluated ahead of its turn on another thread is used only if the counter
    /// and what it read say nothing it depends on has changed since (`Fields::spec_valid`).
    pub version: std::sync::atomic::AtomicU64,
    pub rec_on: std::sync::atomic::AtomicBool,
    pub rec_reads: crate::fastmap::Locked<Vec<(String, String)>>,
    /// THE GRAPH LINK (docs/graph-link.md, "Slice 2: engine interface"): this VM's own namespace (None: nothing is foreign), the replicas of foreign entities (fed by the link,
    /// inert), and the foreign (eid, prop) any evaluation read since the round began (what `Fields` turns into subscriptions)
    pub own_ns: Option<String>,
    pub replicas: std::collections::BTreeMap<String, crate::link::Replica>,
    /// the asker whose evaluation (all the arms of one getter) is open: `eval_traced` does not begin and end a scope of its own for it
    pub open_asker: Option<String>,
    /// the namespaces some link is up to (a peer said hello; a page is talking): a write to another namespace's entity is carried only to one of these
    pub linked: std::collections::BTreeSet<String>,
    pub foreign_reads: crate::fastmap::Locked<std::collections::BTreeSet<(String, String)>>,
    /// how long a read of another namespace may stay `pending` (seconds, `Host::set_pending_s`), and the reads that stayed past it: they read `refused: timeout: ...` until the owner's value comes (docs/graph-link.md, "A pending has a deadline")
    pub pending_s: Option<f64>,
    pub timed_out: std::collections::BTreeSet<(String, String)>,
    /// THE AUTHORED CHANGE FEED (#1143): the writes the seat DECIDED on - outside (person/host/driver/link) and a setter's - since the run began, as `{seq, eid, prop, new, by}`.
    /// RAM only (a ring, 4096), never journalled; a getter's recompute and a VIRTUAL entity are NOT changes. `changes(since)` reads it (the mind's window).
    pub changes: std::collections::VecDeque<serde_json::Value>,
    /// THE CHANGE LOG the peer links read (changelog.rs): every entity whose properties changed, by id
    pub log: crate::changelog::ChangeLog,
    pub loader: Option<Loader>,
    /// stored entities a read loaded in the middle of an evaluation (`fault_now`): in `docs` already, still to be registered with the field (`Fields::complete_arrivals`)
    pub arrived: Vec<String>,
    /// the time of the engine's last round: what a lazy load stamps as its `seen`
    pub last_now: f64,
    /// eid -> the time of its last write: what `<entity>.updated` reads (0 when it has none). Set by the host with each write; writing it is no write (no reaction, no recompute)
    pub updated: HashMap<String, f64>,
    /// eid -> property -> the time of the last change of that property's value: what `time(<entity>.<prop>)` reads. A stored property's time is kept in the row (`StoredRow::changed`); a getter's is RAM (its value is
    /// never stored): it starts again when the entity loads. Set by `hear` with the round's time (an outside write's own, so a replay ends with the same times).
    pub changed: HashMap<String, HashMap<String, f64>>,
    /// eid -> the eid of the cause of its birth: what `<entity>.born_by` reads. Set once at the birth (or when the row loads); absent for an entity with no cause.
    pub born_by: HashMap<String, String>,
    /// THE ENGINE-PROVIDED PORT VALUES (docs/field-as-derivation.md, the full rewrite): the values the ENGINE provides for driver/host
    /// outputs, keyed `(eid, prop)`. A read of such a name returns this value (a getter's home) instead of an entity data cell — so the
    /// entity holds no cell for it. In-memory (a port value); a real object is read by its driver.
    pub engine_values: HashMap<String, HashMap<String, J>>,   // the port store, entity first: an entity's own cells are one lookup, never a walk over everyone's
    /// the touch clock's counter (see `Ent::touched`) and the classes' storage modes (shared with `Fields`)
    pub clock: std::sync::atomic::AtomicU64,
    pub storage: StorageMap,
    pub members: MembersMap,
    pub verbs: VerbsMap,
    pub uncovered: UncoveredMap,
    pub props: PropsMap,
    pub facets: FacetMap,
    pub defs: DefsMap,
    /// the lazy getters (shared with the field) and their parsed expressions: a read of a property the entity does not hold evaluates the one that applies, in the reader's own evaluation
    pub lazy: LazyMap,
    lazy_parsed: std::sync::Mutex<HashMap<String, std::sync::Arc<Result<Node, expr::Err>>>>,
    /// how many lazy getters were COMPUTED (a read served from the evaluation's memo is not one)
    lazy_count: std::sync::atomic::AtomicU64,
    /// the values of the lazy getters read in the evaluation that is running: (eid, prop) -> value; cleared when an evaluation begins (the world is read-only inside one)
    /// the MAPPED classes and the native vector store their `v` lives in (vecstore.rs; docs/cliffvm.md, "Storage modes"). Never evicted: the memory policy unloads entity rows only.
    pub mapped: MappedMap,
    pub vectors: crate::vecstore::VecStores,
    /// GARBAGE COLLECTION of VIRTUAL entities (docs/cliffvm.md): the reverse index of `{"$ref": id}` values (target -> holder -> how many), what each (holder, prop)
    /// holds, the live virtual entities, the ones to look at when the round ends (born, or just released), the owners whose in-flight work ended, the ones the host holds
    /// itself, and the recently collected (a read of one is a null with a reason)
    ref_in: HashMap<String, HashMap<String, u32>>,
    ref_of: HashMap<(String, String), Vec<String>>,
    ref_holders: HashMap<String, u32>,
    virt_live: std::collections::BTreeSet<String>,
    pub gc_candidates: crate::fastmap::Locked<std::collections::BTreeSet<String>>,
    pub gc_owners: crate::fastmap::Locked<std::collections::BTreeSet<String>>,
    pub host_held: HashSet<String>,
    collected: VecDeque<String>,
    collected_set: HashSet<String>,
    /// why a null getter value is null: (eid, prop) -> reason. The value itself is stored as a plain JSON null; reading it back through
    /// an expression gives `V::Nil(reason)` so the reason travels (fields.rs writes it, `why_chain` reads it)
    pub why: std::collections::BTreeMap<(String, String), Reason>,
    /// (entity, property) a getter computed as a plain null (no reason): that null is held, not absent (`View::attr`)
    pub nulled: std::collections::BTreeSet<(String, String)>,
    /// the reasoned nulls inside the list or dict the last `eval_traced` returned (`expr::nested_nulls`), for the getter that stores it
    pub nested_last: Vec<(String, Reason)>,
    /// the locals a getter's block bound in its last evaluation: (eid, prop) -> name -> value (a null shows its reason). `Why` prints them.
    pub locals: std::collections::BTreeMap<(String, String), serde_json::Map<String, J>>,
    /// what each getter read in its last evaluation: (eid, prop) -> the (eid, prop) cells it read, sorted (`reads(eid)` shows them)
    pub getter_reads: std::collections::BTreeMap<(String, String), Vec<(String, String)>>,
    order: Vec<Option<String>>,
    at: HashMap<String, usize>,
    pub triggers: Vec<Trig>,
    by_prop: HashMap<String, HashSet<String>>,
    always: HashSet<String>,
    seen: HashMap<String, f64>,
    state: HashMap<String, HashMap<String, St>>,
    q: VecDeque<Write>,
    /// whether `hear` keeps each write in `q` for the trigger engine (`step`, read by the Python binding). A field host (host.rs) never reads it: it sets this false, or the ring
    /// would hold the last QUEUE_MAX writes with their whole `old` and `new` values for nothing (w28: ~1.6 GB live in a chunk burst).
    pub queue_writes: bool,
    pub dropped: u64,
    pub fired: HashMap<String, u64>,
    pub refused: HashMap<String, u64>,
    /// the store driver (`sql(...)`): the seat's SQLite store, read-only, this engine's own connection
    #[cfg(feature = "store")]
    pub store: Option<crate::store::Store>,
    pub errors: HashMap<String, String>,
    /// `referencing(x, prop)`'s reverse index: prop -> target eid -> the entities whose prop holds it. Built per prop
    /// the first time it is asked for, then kept current on every write, load and removal.
    ref_ix: crate::fastmap::Locked<HashMap<String, HashMap<String, std::collections::BTreeSet<String>>>>,
    /// The walks `instances(<class>)` made over every loaded entity (the cache misses; `inst_scans()`).
    inst_scans: std::sync::atomic::AtomicU64,
    /// `instances(<class>)`'s answer (the sorted eids) per class, lower-cased. An entity that arrives, leaves, changes its class or its `parents` / `scratch` forgets only the answers it can
    /// be in (`inst_touch`): a request that is born (`Request`) leaves `instances('Boot')` alone, so the ten reads of it in a request cost no walk (measured 2026-11-14: 10 ms a walk at 27,000 entities, #1143).
    inst_cache: crate::fastmap::Locked<HashMap<String, std::sync::Arc<Vec<String>>>>,
    seq: u64,
    pub learner: bool,
    pub trace: Option<Vec<String>>,
    cur: Option<Cur>,
    cache: crate::fastmap::Locked<expr::Cache>,
}

/// The ids a value holds as `{"$ref": id}` (anywhere in it): the reference form of an entity stored as a value (`V::Ent` is written that way).
pub fn collect_refs(v: &J, out: &mut Vec<String>) {
    match v {
        J::Object(m) => { if let Some(J::String(r)) = m.get("$ref") { out.push(r.clone()); } for x in m.values() { collect_refs(x, out); } }
        J::Array(a) => for x in a { collect_refs(x, out); },
        _ => {}
    }
}

fn s(j: &J) -> String {
    match j { J::String(x) => x.clone(), J::Null => "None".into(), other => other.to_string() }
}

fn f(j: &J) -> f64 {
    match j { J::Number(n) => n.as_f64().unwrap_or(0.0), J::String(x) => x.trim().parse().unwrap_or(0.0), J::Bool(b) => if *b { 1.0 } else { 0.0 }, _ => 0.0 }
}

fn var(x: &J) -> Option<String> {
    match x { J::String(v) if v.starts_with('?') => Some(v[1..].to_string()), _ => None }
}

fn rpart(x: &str) -> (&str, &str) {
    match x.rfind('.') { Some(i) => (&x[..i], &x[i + 1..]), None => ("", x) }
}

fn bkey(b: &Binding) -> String {
    b.iter().map(|(k, v)| format!("{}\u{1}{}", k, v)).collect::<Vec<_>>().join("\u{2}")
}

fn bind_set(b: &Binding, v: &str, eid: &str) -> Binding {
    let mut o = b.clone();
    o.push((v.to_string(), eid.to_string()));
    o.sort();
    o
}

fn bget<'a>(b: &'a Binding, v: &str) -> Option<&'a String> {
    b.iter().find(|(k, _)| k == v).map(|(_, e)| e)
}

/// What a getter's null value says: a null's note (`absent`, `pending`, `None('why')`) or a FAILURE (`Error`, docs/c1f-error.md). Both are stored as a plain
/// JSON null; a null's reason lives in `Core.why`, an Error's in the entity's own `failed` property (the class `Error`, `Fields::set_failure`).
#[derive(Clone, Debug, PartialEq)]
pub enum Note { Null(Reason), Error(Reason) }
impl Note { pub fn reason(&self) -> &Reason { match self { Note::Null(r) | Note::Error(r) => r } } pub fn is_error(&self) -> bool { matches!(self, Note::Error(_)) } }

/// What the lazy getters read in the evaluation in progress on THIS thread (a lazy getter read twice in one evaluation has one value): per evaluation, so per thread (docs/waves.md, 5e).
thread_local! { static LAZY_MEMO_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
thread_local! { static LAZY_MEMO: std::cell::RefCell<HashMap<(String, String), V>> = std::cell::RefCell::new(HashMap::new()); }

/// Set on the threads that evaluate getters ahead (docs/waves.md, 5e): there a read stamps the entity with the clock as it is and does not advance it (an advance is one write to a cache line every thread shares).
thread_local! { pub static PAR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

struct View<'a> { core: &'a Core }

impl<'a> expr::World for View<'a> {
    /// `reads(eid)`: per getter of the entity, the cells it read in its last evaluation, `{getter: [{eid, prop}, ...]}` (only getters that read something). Not tracked: it is a picture of the graph, read when asked.
    fn reads(&self, eid: &str) -> V {
        let eid = &*self.core.resolved(eid);
        let lo = (eid.to_string(), String::new());
        V::Dict(self.core.getter_reads.range(lo..).take_while(|(k, _)| k.0 == eid).map(|(k, rs)| (k.1.clone(), V::List(rs.iter().map(|(e, p)| V::Dict(vec![("eid".into(), V::Str(e.clone())), ("prop".into(), V::Str(p.clone()))])).collect()))).collect())
    }
    fn changes(&self, since: i64) -> V {
        let head = self.core.changes.back().and_then(|c| c.get("seq").and_then(|s| s.as_i64())).unwrap_or(0);
        let rows: Vec<V> = self.core.changes.iter().filter(|c| c.get("seq").and_then(|s| s.as_i64()).unwrap_or(0) > since).map(|c| crate::expr::from_json(c)).collect();
        V::Dict(vec![("head".into(), V::Int(head)), ("rows".into(), V::List(rows))])
    }

    /// `time(<entity>.<prop>)`: the time of the last change of the property's value; a null that says so while it never had one. The property is a reference: the value is not read.
    fn changed_at(&self, eid: &str, prop: &str) -> V {
        let eid = &*self.core.resolved(eid);
        self.core.rec_read(eid, &format!("{PROP_TIME}{prop}"));
        match self.core.changed.get(eid).and_then(|m| m.get(prop)) { Some(t) => V::Float(*t), None => V::Nil(Reason::Ent(format!("Absent:{eid}.{prop} has never had a value"))) }
    }

    fn attr(&self, eid: &str, attr: &str) -> V {
        let eid = &*self.core.resolved(eid);   // a bare id some twin holds reads the twin (#1143)
        self.core.rec_read(eid, attr);
        if matches!(eid.as_bytes().first(), Some(b'P' | b'A' | b'R' | b'C')) && !self.core.docs.contains_key(eid) { if let Some(v) = expr::reason_attr(eid, attr) { return v; } }   // an engine reason (`Refused:boom`): a synthetic entity with no row, it answers `cls` and `text` (before the foreign test: its detail may hold a `::`)
        if self.core.own_ns.is_some() { if let Some(v) = self.core.foreign_read(eid, attr) { return v; } }
        if let Some(v) = self.core.def_attr(eid, attr) { return v; }   // a definition exposed as an entity (#1143)
        let Some(e) = self.core.docs.get(eid) else {
            if self.core.unloaded.contains_key(eid) { self.core.wanted.borrow_mut().insert(eid.to_string()); return V::None; }   // stored, not loaded: asked for (the host loads it between rounds), not absent
            if self.core.collected_set.contains(eid) { return V::collected(COLLECTED); }   // a virtual entity nothing held any more: a null that says so
            return V::Nil(Reason::Ent(format!("Absent:{eid} does not exist")));   // an entity that is not there: a null that says so
        };
        match attr {
            "eid" => V::Str(eid.to_string()),
            // the first class of the list (the eid class when it is the first, as written there otherwise)
            "cls" => V::Str(match e.class_names().into_iter().find(|c| !c.eq_ignore_ascii_case(ERROR_CLASS)) { Some(c) if !c.eq_ignore_ascii_case(&e.cls) => c, _ => e.cls.clone() }),
            "position" => e.pos.as_ref().map(|p| V::List(p.iter().map(|x| V::Float(*x)).collect())).unwrap_or(V::None),
            BORN_BY => match self.core.born_by.get(eid) { Some(b) => V::Str(b.clone()), None => V::Nil(Reason::Ent(format!("Absent:{eid}.{attr}"))) },   // provided by the VM, a constant: shadows a stored property of that name
            UPDATED => V::Float(self.core.updated.get(eid).copied().unwrap_or(0.0)),   // provided by the VM: shadows a stored property of that name
            TOUCHED if !e.props.contains_key(TOUCHED) => V::Int(e.touched.load(std::sync::atomic::Ordering::Relaxed) as i64),   // likewise (reading it is no touch), unless the entity stores a property of that name (the Python-era `Turn.touched`): its own wins
            PINNED => match self.core.pinned_reason(eid) { Some(r) => V::Str(r), None => V::Bool(false) },
            _ => { self.core.touch(e);
              // the class `Error` overlay: a property listed in the entity's `failed` reads as the Error, whatever it stores (the getter still recomputes under it)
              if let Some(r) = e.failure(attr) { return V::Error(r); }
              if attr == VECTOR_PROP && self.core.is_mapped(&e.cls) { return self.core.vector_value(&e.cls, eid); }
              // the entity's own cell first: in DERIVATION mode a derived value is ALSO kept in the port store (`engine_values`), but that copy is only refreshed
              // when the host drains the round, so reading it DURING the round lags the write by one round (the notification getter saw the previous message). The
              // graph cell is the live value of the round; the port store answers only when the entity holds no cell (a value the host provides: a driver output).
              if let Some(j) = e.props.get(attr).filter(|j| !j.is_null()) {
                  let mut v = expr::from_json(j);
                  if matches!(v, V::List(_) | V::Dict(_)) { self.core.overlay_nested(eid, attr, &mut v); }
                  // a property declared `ref of <type>` holds the text `Entity:id.prop`: it reads back as the reference
                  if REF_PROPS.load(std::sync::atomic::Ordering::Relaxed) { if let V::Str(t) = &v {
                      let classes = e.class_names();
                      if self.core.props.read().unwrap_or_else(|x| x.into_inner()).iter().any(|p| p.prop == attr && matches!(p.ty, crate::syntax::VerbType::Ref(_)) && classes.iter().any(|c| c.eq_ignore_ascii_case(&p.cls))) {
                          if let Ok((id, prop)) = expr::parse_ref(t) { v = V::Ref(id, prop); }
                      }
                  } }
                  return v;
              }
              // an engine-provided port value (a driver/host output): read it in place of a data cell (docs/field-as-derivation.md, the full rewrite)
              if let Some(j) = self.core.engine_values.get(eid).and_then(|m| m.get(attr)) { return expr::from_json(j); }
              if let Some((src, cached)) = self.core.lazy_src_c(eid, attr) {
                  if cached { if let Some((v, _)) = self.core.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&(eid.to_string(), attr.to_string())) { return v; } }
                  return self.core.lazy_value(self, eid, attr, &src);
              }
              // a getter that computed None (`nulled`) is a plain null; a property the entity never had says `absent`, naming both
              self.core.why.get(&(eid.to_string(), attr.to_string())).map(|r| V::Nil(r.clone())).unwrap_or_else(|| if self.core.nulled.contains(&(eid.to_string(), attr.to_string())) { V::None } else { V::Nil(Reason::Ent(format!("Absent:{eid}.{attr}"))) })
            },
        }
    }
    fn refs(&self, eid: &str, prop: &str) -> Vec<String> { self.core.rec_read(REFS, &format!("{}\u{0}{}", prop, eid)); self.core.refs(eid, prop) }
    fn eval_text(&self, eid: &str, src: &str) -> V { self.core.eval_block(self, eid, src, "eval(entity, text) evaluates itself (recursion deeper than 32)") }
    fn host(&self, f: &str, a: &[V]) -> Option<Result<V, String>> {
        if f == "instances" { if let Some(V::Str(c)) = a.first() { self.core.rec_read(CLASS_READ, c); } }
        self.core.native_call(f, a)
    }
    fn is_class(&self, eid: &str, cls: &str) -> bool {
        let eid = &*self.core.resolved(eid);
        self.core.rec_read(eid, "parents");
        if !self.core.docs.contains_key(eid) && self.core.unloaded.contains_key(eid) { self.core.wanted.borrow_mut().insert(eid.to_string()); }
        crate::fields::entity_is(self.core, eid, cls)
    }
    /// `meta('Class:id')` (#1143): the class, its parents, the names of the properties the entity holds (a getter's value is not one), and the getters and setters of its classes. Names only.
    /// A stored entity that is not loaded is asked for, as `attr` does.
    fn meta(&self, eid: &str) -> V {
        let eid = &*self.core.resolved(eid);
        self.core.rec_read(eid, "meta");
        if let Some(d) = self.core.def_props(eid).or_else(|| self.core.pack_view(eid)) {   // a definition exposed as an entity: its class and the names it answers, no getters or setters of its own
            let list = |v: Vec<String>| V::List(v.into_iter().map(V::Str).collect());
            let mut names: Vec<String> = d.keys().cloned().collect(); names.sort();
            return V::Dict(vec![("class".into(), V::Str(class_of_eid(eid))), ("parents".into(), list(vec![])), ("properties".into(), list(names)), ("uncovered".into(), list(vec![])), ("types".into(), V::List(vec![])),
                ("getters".into(), list(vec![])), ("setters".into(), V::List(vec![])), ("verbs".into(), V::List(vec![]))]);
        }
        let Some(e) = self.core.docs.get(eid) else {
            if self.core.unloaded.contains_key(eid) { self.core.wanted.borrow_mut().insert(eid.to_string()); return V::None; }   // stored, not loaded: asked for
            return V::Nil(Reason::Ent(format!("Absent:{eid} does not exist")));   // not there: a null that says so, as `attr` does
        };
        let classes = e.class_names();
        let (mut getters, mut setters): (Vec<String>, Vec<(String, String)>) = (vec![], vec![]);
        {
            let m = self.core.members.read().unwrap_or_else(|x| x.into_inner());
            let mut hit: Vec<&String> = m.keys().filter(|k| k.as_str() == crate::fields::ROOT_CLASS || classes.iter().any(|c| c.eq_ignore_ascii_case(k))).collect();
            hit.sort();
            for k in hit { let (g, s) = &m[k]; for n in g { if !getters.contains(n) { getters.push(n.clone()); } } for p in s { if !setters.contains(p) { setters.push(p.clone()); } } }
        }
        let mut props: Vec<String> = e.props.keys().filter(|k| !getters.contains(k) && !matches!(k.as_str(), "parents" | "failed")).cloned().collect();
        props.sort();
        let list = |v: Vec<String>| V::List(v.into_iter().map(V::Str).collect());
        // the declared verbs (`VERB Class.verb(args)`) of the entity's classes, each with its arguments and doc
        let verbs: Vec<V> = {
            let vs = self.core.verbs.read().unwrap_or_else(|x| x.into_inner());
            let cl = e.class_names();
            vs.iter().filter(|v| cl.iter().any(|c| c.eq_ignore_ascii_case(&v.cls))).map(|v| V::Dict(vec![
                ("verb".into(), V::Str(v.verb.clone())),
                ("doc".into(), V::Str(v.doc.clone())),
                ("args".into(), V::List(v.args.iter().map(|a| V::Dict(vec![
                    ("name".into(), V::Str(a.name.clone())), ("type".into(), V::Str(a.ty.name())), ("required".into(), V::Bool(a.required)),
                    ("default".into(), match &a.default { None | Some(serde_json::Value::Null) => V::None, Some(serde_json::Value::Bool(b)) => V::Bool(*b), Some(serde_json::Value::Number(n)) => V::Float(n.as_f64().unwrap_or(0.0)), Some(serde_json::Value::String(t)) => V::Str(t.clone()), Some(_) => V::None }),
                ])).collect())),
                ("schema".into(), crate::syntax::verb_schema(v)),
            ])).collect()
        };
        V::Dict(vec![
            ("class".into(), self.attr(eid, "cls")),
            ("parents".into(), list(classes.clone())),
            ("properties".into(), list(props)),
            ("uncovered".into(), { let u = self.core.uncovered.read().unwrap_or_else(|x| x.into_inner()); list(getters.iter().filter(|g| classes.iter().any(|c| u.iter().any(|(uc, up)| uc.eq_ignore_ascii_case(c) && up == *g))).cloned().collect()) }),
            ("types".into(), { let ps = self.core.props.read().unwrap_or_else(|x| x.into_inner()); V::List(ps.iter().filter(|p| classes.iter().any(|c| c.eq_ignore_ascii_case(&p.cls))).map(|p| V::Dict(vec![("prop".into(), V::Str(p.prop.clone())), ("type".into(), V::Str(p.ty.name()))])).collect()) }),
            ("getters".into(), list(getters)),
            ("setters".into(), V::List(setters.into_iter().map(|(p, n)| V::Dict(vec![("prop".into(), V::Str(p)), ("name".into(), V::Str(n))])).collect())),
            ("verbs".into(), V::List(verbs)),
        ])
    }

    /// E2 (the read path): the graph's SHAPE -- `structure('')` lists every class; `structure('Chat')` gives one class's getters/setters and the PACK that owns each definition.
    fn structure(&self, cls: &str) -> V {
        let f = self.core.facets.read().unwrap_or_else(|e| e.into_inner());
        let one = |c: &str, fa: &Facet| V::Dict(vec![
            ("class".into(), V::Str(c.to_string())),
            ("owner".into(), V::Str(fa.owner.clone())),
            ("getters".into(), V::Dict(fa.getters.iter().map(|(p, pk)| (p.clone(), V::Str(pk.clone()))).collect())),
            ("setters".into(), V::Dict(fa.setters.iter().map(|(p, n, pk)| (p.clone(), V::Dict(vec![("name".into(), V::Str(n.clone())), ("pack".into(), V::Str(pk.clone()))]))).collect())),
        ]);
        if cls.is_empty() { V::Dict(f.iter().map(|(c, fa)| (c.clone(), one(c, fa))).collect()) }
        else { match f.get(cls) { Some(fa) => one(cls, fa), None => V::Nil(Reason::Ent(format!("no such class: {cls}"))) } }
    }
}

/// A view that records what an evaluation read: (eid, field) for every attribute, and (REFS, prop) for every
/// `referencing(_, prop)`. #994 getters: these are the getter's inputs.
pub const REFS: &str = "\u{0}refs";
/// What `Core::eval_traced_ro` returns: the value or the error, what was read, the null's note, the locals, the nested nulls of the value.
pub struct RoEval { pub r: Result<serde_json::Value, String>, pub reads: Vec<(String, String)>, pub nil: Option<Note>, pub locals: Vec<(String, V)>, pub nested: Vec<(String, Reason)> }

struct Traced<'a> { inner: View<'a>, reads: std::cell::RefCell<Vec<(String, String)>>, host: Option<&'a dyn Host>, asker: &'a str,
    /// how many off-engine reads (`sql`, `jsonl`, `read`, `listdir`, `stat`, a slow host function) answered PENDING during this evaluation: `eval(entity, text)` is not final while a read it made is still waiting
    pending: std::cell::Cell<u32>,
    /// how many reads of ANOTHER namespace's entity answered pending during this evaluation: a value made from one is not final (#1143: a getter cannot hide a pending read behind text)
    waiting: std::cell::Cell<u32> }

/// The read key a getter's query is tracked under: when its rows arrive, the getter is dirty (fields.rs).
pub const SQL: &str = "\u{0}sql";
/// what a call of `near(.., '<Class>', ..)` reads: a write, clearing or removal of a vector of that class marks it (the getters that call `near` recompute)
pub const VECTORS_READ: &str = "\u{0}vectors";
/// the property a MAPPED class keeps in the native vector store
pub const VECTOR_PROP: &str = "v";
/// The read key of `instances(cls)`: a birth or a retirement of that class makes the reader dirty (fields.rs).
pub const CLASS_READ: &str = "\u{0}class";

impl<'a> Traced<'a> {
    /// A read of another namespace that answered pending: what this evaluation makes of it is not final.
    fn note_waiting(&self, v: &V) { if matches!(v, V::Nil(Reason::Ent(t)) if t.starts_with("Pending:")) { self.waiting.set(self.waiting.get() + 1); } }
    /// A value made from a read that is still waiting for its owner is itself waiting, whatever it built around it (a getter cannot hide a pending read behind text): null with the reason `pending`. A list or a dict is made, the pending read is a pending null inside it (a reply with an optional part that is not there yet is still a reply).
    fn settle(&self, v: V) -> V { if self.waiting.get() > 0 && !matches!(v, V::None | V::Nil(_) | V::Error(_) | V::List(_) | V::Dict(_)) { V::pending("a read of another graph's entity has not been answered by its owner") } else { v } }
}

impl<'a> expr::World for Traced<'a> {
    fn reads(&self, eid: &str) -> V { self.inner.reads(eid) }
    fn changes(&self, since: i64) -> V { self.inner.changes(since) }
    fn changed_at(&self, eid: &str, prop: &str) -> V {
        self.reads.borrow_mut().push((eid.to_string(), format!("{PROP_TIME}{prop}")));   // the reader depends on the change time, not on the value
        self.inner.changed_at(eid, prop)
    }
    fn attr(&self, eid: &str, attr: &str) -> V {
        self.reads.borrow_mut().push((eid.to_string(), attr.to_string()));
        if let Some(t) = self.inner.core.twin_key(eid) { self.reads.borrow_mut().push((t, attr.to_string())); }   // a bare id nobody holds: also read under its twin (born later, changed)
        if let Some((src, cached)) = self.inner.core.lazy_src_c(eid, attr) {   // a lazy getter is evaluated HERE: what it reads is read by this reader
            if !cached { return self.inner.core.lazy_value(self, eid, attr, &src); }
            let key = (eid.to_string(), attr.to_string());
            let hit = self.inner.core.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key);
            if let Some((v, reads)) = hit { self.reads.borrow_mut().extend(reads); return v; }   // kept: the reader depends on what the kept value read
            let (start, pend, hits) = (self.reads.borrow().len(), self.pending.get(), LAZY_MEMO_HITS.with(|h| h.get()));
            let v = self.inner.core.lazy_value(self, eid, attr, &src);
            // kept only when nothing it read was waiting (a pending read, a stored entity not loaded) and no other lazy getter's value came from this evaluation's memo (its reads were counted where it was first read)
            if !matches!(v, V::None | V::Nil(_) | V::Error(_)) && self.pending.get() == pend && !self.inner.core.has_wanted() && LAZY_MEMO_HITS.with(|h| h.get()) == hits {
                let reads: Vec<(String, String)> = self.reads.borrow()[start..].to_vec();
                self.inner.core.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).put(key, v.clone(), reads);
            }
            return v;
        }
        let v = self.inner.attr(eid, attr);
        self.note_waiting(&v);
        v
    }
    fn eval_text(&self, eid: &str, src: &str) -> V {
        // a text that asked an off-engine read still waiting is itself waiting, whatever it built around it (Memo, 2026-11-29: `{'ok': rows != None}` is a complete dict made from a pending read): a value that
        // is already null (the text answered `None` while it waits) stays as it is
        let before = self.pending.get();
        let v = self.inner.core.eval_block(self, eid, src, "eval(entity, text) evaluates itself (recursion deeper than 32)");
        if self.pending.get() > before && !matches!(v, V::None | V::Nil(_) | V::Error(_)) { return V::pending("a read the text asked has not answered"); }
        v
    }   // evaluated HERE: what the block reads is read by this reader
    fn refs(&self, eid: &str, prop: &str) -> Vec<String> {
        self.reads.borrow_mut().push((REFS.to_string(), format!("{}\u{0}{}", prop, eid)));   // per (prop, target)
        self.inner.refs(eid, prop)
    }
    /// `x is Class` reads the entity's `parents`: the getter that asked is dirty when they change
    fn is_class(&self, eid: &str, cls: &str) -> bool {
        self.reads.borrow_mut().push((eid.to_string(), "parents".to_string()));
        if let Some(t) = self.inner.core.twin_key(eid) { self.reads.borrow_mut().push((t, "parents".to_string())); }
        self.inner.is_class(eid, cls)
    }
    /// every property of the entity is read: a change of any of them (and a new one, and its classes) makes the getter that asked dirty
    fn structure(&self, cls: &str) -> V { self.inner.structure(cls) }
    fn meta(&self, eid: &str) -> V {
        // another namespace's entity: its names are what its OWNER says, a read of the reserved id `<ns>::#meta:<id>` (prop `meta`, pending until the owner answers), tracked as any read
        if self.inner.core.is_foreign(eid) && self.inner.core.replicas.contains_key(eid) && self.inner.core.docs.contains_key(eid) {
            // a live replica holds the values the owner has published; the owner's names (when it has published them) also list what has not come yet, which reads `pending`
            if let Some((ns, rest)) = eid.split_once("::") {
                let key = format!("{ns}::#meta:{rest}");
                self.reads.borrow_mut().push((key.clone(), "meta".to_string()));
                let own: Vec<V> = self.inner.core.docs.get(&key).and_then(|d| d.props.get("meta")).and_then(|m| m.get("properties")).and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|n| n.as_str().map(|n| V::Str(n.to_string()))).collect()).unwrap_or_default();
                let m = self.inner.meta(eid);
                if let V::Dict(mut d) = m {
                    if !own.is_empty() {
                        for (k, v) in d.iter_mut() { if k == "properties" { if let V::List(l) = v { let have: Vec<V> = std::mem::take(l); let mut all = own.clone(); for h in have { let dup = matches!((&h, ()), (V::Str(x), ()) if own.iter().any(|o| matches!(o, V::Str(y) if y == x))); if !dup { all.push(h); } } *l = all; } } }
                    }
                    self.reads.borrow_mut().push((eid.to_string(), "parents".to_string()));
                    return V::Dict(d);
                }
                return m;
            }
        }
        if self.inner.core.is_foreign(eid) && !self.inner.core.docs.contains_key(eid) {
            if let Some((ns, rest)) = eid.split_once("::") {
                let key = format!("{ns}::#meta:{rest}");
                self.reads.borrow_mut().push((key.clone(), "meta".to_string()));
                if let Some(v) = self.inner.core.foreign_read(&key, "meta") { self.note_waiting(&v); return v; }
                return match self.inner.core.docs.get(&key).and_then(|d| d.props.get("meta")) { Some(j) => expr::from_json(j), None => V::None };
            }
        }
        let m = self.inner.meta(eid);
        if let V::Dict(d) = &m {
            self.reads.borrow_mut().push((eid.to_string(), "parents".to_string()));
            for (k, v) in d { if k == "properties" { if let V::List(l) = v { for n in l { if let V::Str(n) = n { self.reads.borrow_mut().push((eid.to_string(), n.clone())); } } } } }
        }
        m
    }
    /// The host's functions run on live rounds only: a silent compute (rebuild, birth) never calls out, its value
    /// is None until the next live round reads its inputs again.
    fn host(&self, f: &str, a: &[V]) -> Option<Result<V, String>> {
        if f == "instances" {
            if let Some(V::Str(c)) = a.first() {
                match self.inner.core.foreign_list_key(c) {
                    Some(k) => self.reads.borrow_mut().push((k, "ids".to_string())),   // another namespace's list: a read of the reserved id the owner serves (docs/graph-link.md)
                    None => self.reads.borrow_mut().push((CLASS_READ.to_string(), c.clone())),
                }
            }
            let r = self.inner.core.native_call(f, a);
            if let Some(Ok(v)) = &r { self.note_waiting(v); }
            return r;
        }
        if f == "read" || f == "listdir" || f == "stat" {   // the fs driver: asked like a query (drivers.rs)
            let r = self.inner.core.fs_request(self.asker, f, a);
            if let Some(k) = r.1 { self.reads.borrow_mut().push((SQL.to_string(), k)); }
            if matches!(&r.0, Ok(V::Nil(Reason::Ent(t))) if t.starts_with("Pending:")) { self.pending.set(self.pending.get() + 1); }
            return Some(r.0);
        }
        if f == "sql" || f == "jsonl" {       // the store driver: asked, never waited for (store.rs)
            let r = if f == "sql" { self.inner.core.sql_request(self.asker, a) } else { self.inner.core.jsonl_request(self.asker, a) };
            if let Some(k) = r.1 { self.reads.borrow_mut().push((SQL.to_string(), k)); }
            if matches!(&r.0, Ok(V::Nil(Reason::Ent(t))) if t.starts_with("Pending:")) { self.pending.set(self.pending.get() + 1); }
            return Some(r.0);
        }
        if f == "near" { if let Some(V::Str(c)) = a.get(1) { self.reads.borrow_mut().push((VECTORS_READ.to_string(), c.clone())); } }
        if let Some(r) = self.inner.core.native_call(f, a) { if let Ok(v) = &r { self.note_waiting(v); } return Some(r); }
        let Some(h) = self.host else { return Some(Ok(V::None)) };
        let args = match a.iter().map(expr::to_json).collect::<Result<Vec<_>, _>>() { Ok(v) => v, Err(e) => return Some(Err(e)) };
        let args_s = serde_json::Value::Array(args).to_string();
        if let Some(job) = h.call_later(f, &args_s, self.asker) {
            let r = self.inner.core.host_request(self.asker, f, &args_s, job);
            if let Some(k) = r.1 { self.reads.borrow_mut().push((SQL.to_string(), k)); }
            if matches!(&r.0, Ok(V::Nil(Reason::Ent(t))) if t.starts_with("Pending:")) { self.pending.set(self.pending.get() + 1); }
            return Some(r.0);
        }
        match expr::waiting(|| h.call(f, &args_s))? {
            Ok(s) => Some(serde_json::from_str::<serde_json::Value>(&s).map(|j| expr::from_json(&j)).map_err(|e| format!("{}: {}", f, e))),
            Err(e) => Some(Err(format!("{}: {}", f, e))),
        }
    }
}

/// ch.py's LEVEL_VERBS: the conditions that read the store when they are evaluated.
const LEVEL_VERBS: [&str; 9] = ["near", "away", "above", "below", "pos", "vel", "align", "around", "quiet"];

pub enum Step {
    Idle,
    Done(i64),
    Fire(J),
}

impl Core {
    pub fn new() -> Self {
        Core {
            verbs: Default::default(),
            uncovered: Default::default(),
            props: Default::default(),
            why: Default::default(), nulled: Default::default(), nested_last: vec![], locals: Default::default(), getter_reads: Default::default(),
            lazy: Default::default(), lazy_parsed: Default::default(), lazy_count: Default::default(), 
            inst_scans: Default::default(), inst_cache: Default::default(), docs: Default::default(), unloaded: HashMap::new(), evicted: HashMap::new(), wanted: Default::default(), rec_on: Default::default(), version: Default::default(), rec_reads: Default::default(), own_ns: None, open_asker: None, linked: Default::default(), replicas: Default::default(), foreign_reads: Default::default(), pending_s: None, timed_out: Default::default(), changes: Default::default(), log: Default::default(), loader: None, arrived: vec![], last_now: 0.0, updated: HashMap::new(), changed: HashMap::new(), born_by: HashMap::new(), engine_values: Default::default(), clock: Default::default(), storage: Default::default(), members: Default::default(), facets: Default::default(), defs: Default::default(), mapped: Default::default(), vectors: Default::default(), ref_in: Default::default(), ref_of: Default::default(), ref_holders: Default::default(), virt_live: Default::default(), gc_candidates: Default::default(), gc_owners: Default::default(), host_held: Default::default(), collected: Default::default(), collected_set: Default::default(), order: Vec::new(), at: HashMap::new(), triggers: Vec::new(),
            by_prop: HashMap::new(), always: HashSet::new(), seen: HashMap::new(), state: HashMap::new(),
            q: VecDeque::new(), queue_writes: true, dropped: 0, fired: HashMap::new(), refused: HashMap::new(), errors: HashMap::new(),
            seq: 0, learner: false, trace: None, cur: None, cache: crate::fastmap::Locked::new(expr::Cache::new()), ref_ix: Default::default(),
            #[cfg(feature = "store")]
            store: None,
        }
    }

    /// The eids a value points at: a string, or the strings in a list.
    pub fn targets(v: &J) -> Vec<String> {
        match v { J::String(s) => vec![s.clone()], J::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(), _ => vec![] }
    }

    /// The entities whose `prop` holds `eid` (sorted): an index lookup after the prop's first use.
    pub fn refs(&self, eid: &str, prop: &str) -> Vec<String> {
        let mut ix = self.ref_ix.borrow_mut();
        let m = ix.entry(prop.to_string()).or_insert_with(|| {
            let mut m: HashMap<String, std::collections::BTreeSet<String>> = HashMap::new();
            for (k, e) in &self.docs {
                if let Some(v) = e.props.get(prop) { for t in Self::targets(v) { m.entry(t).or_default().insert(k.clone()); } }
            }
            m
        });
        m.get(eid).map(|s| s.iter().cloned().collect()).unwrap_or_default()
    }

    /// Keep the index current for one entity's prop going from `old` to `new`.
    fn reindex(&self, eid: &str, prop: &str, old: Option<&J>, new: Option<&J>) {
        let mut ix = self.ref_ix.borrow_mut();
        let Some(m) = ix.get_mut(prop) else { return };
        if let Some(o) = old { for t in Self::targets(o) { if let Some(s) = m.get_mut(&t) { s.remove(eid); } } }
        if let Some(n) = new { for t in Self::targets(n) { m.entry(t).or_default().insert(eid.to_string()); } }
    }

    fn reindex_entity(&self, eid: &str, old: Option<&Map<String, J>>, new: Option<&Map<String, J>>) {
        let props: Vec<String> = self.ref_ix.borrow().keys().cloned().collect();
        for p in props { self.reindex(eid, &p, old.and_then(|o| o.get(&p)), new.and_then(|n| n.get(&p))); }
    }

    // ---- the mirror ----------------------------------------------------------------------------
    pub fn load(&mut self, eid: String, cls: String, props: Map<String, J>, pos: Option<Vec<f64>>, now: f64) {
        if !self.at.contains_key(&eid) {
            self.at.insert(eid.clone(), self.order.len());
            self.order.push(Some(eid.clone()));
        }
        self.seen.insert(eid.clone(), now);
        let old = self.docs.get(&eid).map(|e| e.props.clone());
        self.reindex_entity(&eid, old.as_ref(), Some(&props));
        if let Some(o) = &old { for k in o.keys() { self.set_refs(&eid, k, None); } }
        for (k, v) in &props { self.set_refs(&eid, k, Some(v)); }
        if self.is_virtual_class(&cls) { self.virt_live.insert(eid.clone()); self.gc_candidates.borrow_mut().insert(eid.clone()); self.forget_collected(&eid); }
        self.bump_version();
        let touched = std::sync::atomic::AtomicU64::new(self.bump());
        if let Some(o) = self.docs.get(&eid) { self.inst_touch(&o.cls, o.props.get("parents")); }
        self.inst_touch(&cls, props.get("parents"));
        self.log.note(&eid);
        self.docs.insert(eid, Ent { cls, props, pos, touched });
    }

    /// The live store's content for an entity, with no write behind it (a sweep re-reads what was
    /// changed in place); its `seen` time is untouched.
    pub fn refresh(&mut self, eid: String, cls: String, props: Option<Map<String, J>>, pos: Option<Vec<f64>>) {
        if !self.at.contains_key(&eid) {
            self.at.insert(eid.clone(), self.order.len());
            self.order.push(Some(eid.clone()));
        }
        // a position of one NaN: keep the mirror's (a sweep with no geometric trigger doesn't copy them)
        let keep_pos = matches!(&pos, Some(v) if v.len() == 1 && v[0].is_nan());
        if let Some(o) = self.docs.get(&eid) { self.inst_touch(&o.cls, o.props.get("parents")); }
        self.inst_touch(&cls, props.as_ref().and_then(|p| p.get("parents")).or_else(|| self.docs.get(&eid).and_then(|o| o.props.get("parents"))));
        self.bump_version();
        self.log.note(&eid);
        match (self.docs.get_mut(&eid), props) {
            (Some(e), None) => { e.cls = cls; if !keep_pos { e.pos = pos; } }   // positions only (an `around` sweep)
            (Some(e), Some(props)) if keep_pos => { e.cls = cls; e.props = props; }
            (_, props) => { let touched = std::sync::atomic::AtomicU64::new(self.bump());
                self.docs.insert(eid, Ent { cls, props: props.unwrap_or_default(), pos: if keep_pos { None } else { pos }, touched }); }
        }
    }

    /// What a sweep can read: (every entity's position is needed -- an `around` trigger --, the entities
    /// the sweep's triggers can bind or name). Empty when no trigger is the sweep's.
    pub fn sweep_eids(&mut self, host: &dyn Host) -> (bool, bool, Vec<String>) {
        let mut memo = Memo::default();
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut all = false;
        let mut geo = false;
        let specs: Vec<Spec> = self.triggers.iter().filter_map(|t| t.spec.clone())
            .filter(|sp| !sp.when.iter().any(|a| s(&a[0]) == "changed")
                // a `changed` trigger is not swept, but a condition beside it reads the store when its
                // write arrives; only a bare one has nothing here that a sweep must keep fresh
                || sp.when.iter().any(|a| LEVEL_VERBS.contains(&s(&a[0]).as_str()))
                || sp.wh.iter().any(|a| s(&a[0]) == "filter")).collect();
        for sp in &specs {
            if sp.when.iter().any(|a| s(&a[0]) == "around") { all = true; }
            if sp.when.iter().any(|a| matches!(s(&a[0]).as_str(), "near" | "away" | "pos" | "around")) { geo = true; }
            for a in &sp.wh {
                let kind = s(&a[0]);
                if kind == "isa" || kind == "is" || kind == "dispatches" {
                    for e in self.candidates(host, a, &mut memo) { if seen.insert(e.clone()) { out.push(e); } }
                }
            }
            for a in &sp.when {
                for x in a.iter().skip(1) {
                    if let J::String(r) = x {
                        if !r.starts_with('?') && s(&a[0]) != "above" && s(&a[0]) != "below" && s(&a[0]) != "every" {
                            if let Some(e) = self.lookup(host, r) { if seen.insert(e.clone()) { out.push(e); } }
                        }
                    }
                }
            }
        }
        (all, geo, out)
    }

    fn remove(&mut self, eid: &str) {
        if let Some(i) = self.at.remove(eid) { self.order[i] = None; }
        self.updated.remove(eid);
        self.changed.remove(eid);
        self.born_by.remove(eid);
        if let Some(o) = self.docs.get(eid) { self.inst_touch(&o.cls, o.props.get("parents")); }
        self.bump_version();
        self.log.note(eid);
        if let Some(e) = self.docs.remove(eid) {
            self.reindex_entity(eid, Some(&e.props), None);
            for k in e.props.keys() { self.set_refs(eid, k, None); }
        }
        self.virt_live.remove(eid);
        // the load order keeps a hole per removed entity: closed when they are more than the live ones, so load/unload cycles do not grow it (amortised O(1))
        if self.order.len() > 64 && self.order.len() > 2 * self.at.len() {
            self.order.retain(|o| o.is_some());
            for (i, o) in self.order.iter().enumerate() { if let Some(e) = o { self.at.insert(e.clone(), i); } }
        }
    }

    // ---- the graph link (docs/graph-link.md, "Slice 2: engine interface") ---------------------------------------------------------------------------------
    /// Tell the engine its own namespace (`p<hex>` for a page, `membrane` for the seat). Until then nothing is foreign.
    pub fn set_ns(&mut self, ns: &str) { self.own_ns = Some(ns.to_string()); }
    /// A foreign id: it has `::` and the text before it is not this VM's namespace.
    pub fn is_foreign(&self, eid: &str) -> bool {
        // a namespace is the text before a LEADING `::` and has no `:` in it (`membrane::Thing:k`); a `::` later is part of the key (`Keep:a::b` is a Keep)
        match (&self.own_ns, eid.split_once("::")) { (Some(ns), Some((p, _))) => !p.is_empty() && !p.contains(':') && p != ns, _ => false }
    }
    /// The names of an entity (what `meta(eid)` says: its class, parents, properties, getters, setters) as JSON, null when there is no such entity: what a page serves when another namespace asks for them (`<ns>::#meta:<id>`).
    pub fn meta_json(&self, eid: &str) -> serde_json::Value { let m = expr::World::meta(&View { core: self }, eid); match &m { V::Dict(_) => expr::to_json(&m).unwrap_or(serde_json::Value::Null), _ => serde_json::Value::Null } }
    /// `ns::Class` (a class of ANOTHER namespace, as `instances` takes it): the reserved id its owner serves the list under, `ns::#list:Class`. None for a class of this VM.
    pub fn foreign_list_key(&self, c: &str) -> Option<String> {
        let (ns, cls) = c.split_once("::")?;
        if cls.is_empty() || !self.is_foreign(&format!("{ns}::{cls}")) { return None }
        Some(format!("{ns}::#list:{cls}"))
    }
    /// The seat's own namespace twin of a bare id (#1143): `Thing:t1` when no entity has that id (loaded, stored or collected) is `<own ns>::Thing:t1`. None for an id that has `::`
    /// (it names its namespace), for a bare id some entity holds, and before the engine knows its namespace. The twin need not exist: a read that found nothing is also noted under it,
    /// so the reader is dirty when the twin is born.
    pub fn twin_key(&self, eid: &str) -> Option<String> {
        let ns = self.own_ns.as_deref()?;
        if eid.contains("::") || self.docs.contains_key(eid) || self.unloaded.contains_key(eid) || self.collected_set.contains(eid) { return None; }
        Some(format!("{ns}::{eid}"))
    }
    /// The id a read goes to: the twin when the bare id is held by nobody and the twin is (loaded or stored), else the id as written.
    fn resolved<'e>(&self, eid: &'e str) -> std::borrow::Cow<'e, str> {
        match self.twin_key(eid) { Some(t) if self.docs.contains_key(&t) || self.unloaded.contains_key(&t) => std::borrow::Cow::Owned(t), _ => std::borrow::Cow::Borrowed(eid) }
    }
    /// A foreign entity the link feeds: inert (no getter, no setter).
    pub fn is_replica(&self, eid: &str) -> bool { !self.replicas.is_empty() && self.replicas.contains_key(eid) }
    /// What reading `eid.attr` says when `eid` is foreign and not an ordinary local entity: the reasoned null (`pending`, `absent`, `refused`), or None when the replica holds the value
    /// (the read goes on as usual). The read is noted (`foreign_reads`) for the subscriptions.
    fn foreign_read(&self, eid: &str, attr: &str) -> Option<V> {
        if !self.is_foreign(eid) { return None; }
        let rep = self.replicas.get(eid);
        if rep.is_none() && self.docs.contains_key(eid) { return None; }   // a local entity that has a foreign-looking id: not a replica, no subscription
        let special = crate::link::is_special(attr);
        self.foreign_reads.borrow_mut().insert((eid.to_string(), attr.to_string()));   // a special one too (`eid`, `cls`): the owner answers it, by the entity or by its absence
        match rep.map(|r| &r.state) {
            Some(crate::link::ReplicaState::Gone) => Some(V::Nil(Reason::Ent(format!("Absent:{eid} does not exist")))),
            Some(crate::link::ReplicaState::Refused(why)) => Some(V::refused(why)),
            Some(crate::link::ReplicaState::Live) if special || rep.map_or(false, |r| r.have.contains(attr)) => None,
            _ if self.timed_out.contains(&(eid.to_string(), attr.to_string())) => Some(V::refused(format!("timeout: {eid}.{attr} did not answer in {} s", self.pending_s.unwrap_or(0.0)))),
            _ => Some(V::Nil(Reason::Ent(format!("Pending:{eid}.{attr}")))),
        }
    }
    /// Whether a read of `eid.attr` (another namespace's) is still waiting for the owner: no answer yet, or the entity is live and has not that property (the owner has not published it).
    pub fn read_pending(&self, eid: &str, attr: &str) -> bool {
        let rep = self.replicas.get(eid);
        match rep.map(|r| &r.state) {
            Some(crate::link::ReplicaState::Gone) | Some(crate::link::ReplicaState::Refused(_)) => false,
            Some(crate::link::ReplicaState::Live) if crate::link::is_special(attr) || rep.map_or(false, |r| r.have.contains(attr)) => false,
            _ => true,
        }
    }
    /// How long the owner of `eid` is given: the pending time, or the entity's own `wait_s` (a number its owner publishes) when that is larger.
    pub fn pending_limit(&self, eid: &str) -> Option<f64> { let own = self.docs.get(eid).and_then(|e| e.props.get("wait_s")).and_then(|v| v.as_f64()); match (self.pending_s, own) { (None, _) => None, (Some(p), None) => Some(p), (Some(p), Some(w)) => Some(w.max(p)) } }
    /// The revisions held: eid -> the last `rev` applied (what a client says in `hello.have`).
    pub fn replica_revs(&self) -> Vec<(String, f64)> { self.replicas.iter().filter(|(_, r)| r.state == crate::link::ReplicaState::Live).map(|(k, r)| (k.clone(), r.rev)).collect() }
    /// The entities a retired `Vm:<ns>` takes with it: every id starting with `<ns>::`.
    pub fn namespace_of_vm(eid: &str) -> Option<String> { eid.strip_prefix("Vm:").filter(|n| !n.is_empty() && !n.contains(':')).map(|n| format!("{n}::")) }
    /// Forget the replica notes under a prefix (a retired namespace).
    pub fn forget_replicas(&mut self, prefix: &str) { self.replicas.retain(|k, _| !k.starts_with(prefix)); }

    /// The next place in the touch clock.
    /// The read of an entity stamps it for the LRU: the next clock value, or on a thread that evaluates ahead the value as it stands (no write to the shared clock, and the entity's own stamp is written only if it differs).
    #[inline] pub fn touch(&self, e: &Ent) {
        let t = if PAR.with(|p| p.get()) { self.clock.load(std::sync::atomic::Ordering::Relaxed) } else { self.bump() };
        if e.touched.load(std::sync::atomic::Ordering::Relaxed) != t { e.touched.store(t, std::sync::atomic::Ordering::Relaxed); }
    }
    #[inline] pub fn bump_version(&self) { self.version.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    pub fn bump(&self) -> u64 { self.clock.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 }

    // ---- garbage collection of virtual entities (docs/cliffvm.md, "Garbage collection") --------------------------------------------------------------------
    fn is_virtual_class(&self, cls: &str) -> bool { self.storage.read().unwrap_or_else(|x| x.into_inner()).get(cls).copied() == Some(Storage::Virtual) }

    /// Keep the reverse index of `$ref` values current for one (holder, prop): what it held is dropped (a virtual target that lost a holder is a candidate), what it
    /// holds now is added. Cheap when neither side has a reference (one lookup and a walk of the new value).
    fn set_refs(&mut self, holder: &str, prop: &str, new: Option<&J>) {
        let mut ts: Vec<String> = vec![];
        if let Some(n) = new { collect_refs(n, &mut ts); }
        if ts.is_empty() && !self.ref_holders.contains_key(holder) { return; }
        if let Some(old) = self.ref_of.remove(&(holder.to_string(), prop.to_string())) {
            if let Some(c) = self.ref_holders.get_mut(holder) { *c -= 1; if *c == 0 { self.ref_holders.remove(holder); } }
            for t in old {
                let Some(m) = self.ref_in.get_mut(&t) else { continue };
                if let Some(c) = m.get_mut(holder) { *c -= 1; if *c == 0 { m.remove(holder); } }
                if m.is_empty() { self.ref_in.remove(&t); }
                self.gc_candidates.borrow_mut().insert(t);   // whoever still holds it may be a loop nothing else supports: look again
            }
        }
        if ts.is_empty() { return; }
        for t in &ts { *self.ref_in.entry(t.clone()).or_default().entry(holder.to_string()).or_insert(0) += 1; }
        *self.ref_holders.entry(holder.to_string()).or_insert(0) += 1;
        self.ref_of.insert((holder.to_string(), prop.to_string()), ts);
    }

    fn forget_collected(&mut self, eid: &str) { self.collected_set.remove(eid); }

    /// Remember a collected entity: a read of it is a null with a reason (`COLLECTED`).
    pub fn note_collected(&mut self, eid: &str) {
        if self.collected_set.insert(eid.to_string()) { self.collected.push_back(eid.to_string()); }
        while self.collected.len() > COLLECTED_KEPT { if let Some(o) = self.collected.pop_front() { self.collected_set.remove(&o); } }
    }

    /// The owner an entity's id names when it is `<Class>:<owner id>:<n>` (a command's chunk: `Chunk:<command>:<n>`): what an in-flight effect on the owner holds.
    fn embedded_owner<'a>(&self, eid: &'a str, cls: &str) -> Option<&'a str> {
        let rest = eid.strip_prefix(cls)?.strip_prefix(':')?;
        rest.rsplit_once(':').map(|(o, _)| o).filter(|o| !o.is_empty())
    }

    /// Does an in-flight driver hold this virtual entity? A connection still open (a request not answered, a stream not closed), an effect on it whose receipt the
    /// engine has not taken, the listener it opened, an effect on its embedded owner (a running command's chunks), or the host itself (`host_held`).
    fn in_flight(&self, eid: &str, e: &Ent) -> bool {
        if self.host_held.contains(eid) { return true; }
        #[cfg(feature = "store")]
        if let Some(st) = &self.store {
            if st.holds(eid) { return true; }
            if let Some(n) = e.props.get("conn").and_then(|c| c.as_u64()) { if st.conn_held(n) { return true; } }
            if let Some(o) = self.embedded_owner(eid, &e.cls) { if st.holds(o) { return true; } }
        }
        #[cfg(not(feature = "store"))]
        { let _ = e; }
        false
    }

    /// Is this entity held? A stored (non-virtual) entity is a root. A virtual one is held by an in-flight driver, by its parent (a colon-path child lives while the
    /// parent entity does), or by a holder of its id that is held itself (`seen` ends a cycle: a loop of virtual entities that nothing else holds supports nobody).
    fn held(&self, v: &str, dead: &HashSet<String>, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(v.to_string()) { return false; }
        let Some(e) = self.docs.get(v) else { return false };
        if !self.virt_live.contains(v) { return true; }
        if self.in_flight(v, e) { return true; }
        if let Some((p, _)) = v.rsplit_once(':') { if self.docs.contains_key(p) && !dead.contains(p) { return true; } }
        // a namespaced id lives with its root `Vm:<ns>` (docs/graph-link.md, section 2)
        if let Some((ns, _)) = v.split_once("::") { let root = format!("Vm:{ns}"); if self.docs.contains_key(&root) && !dead.contains(&root) { return true; } }
        if let Some(m) = self.ref_in.get(v) {
            for h in m.keys() { if h != v && !dead.contains(h) && self.held(h, dead, seen) { return true; } }
        }
        false
    }

    /// THE COLLECTOR, at the end of a round: the virtual entities that nothing holds, found from the CANDIDATES only (born this round, or released: a holder gave
    /// the reference up, a holder was collected, an effect's receipt was taken). A dead entity releases what it held, so the pass runs on until nothing new dies.
    /// No scan of the field: the cost is the candidates times the length of the chains of holders they walk (usually one), plus one pass over the LIVE virtual
    /// entities when an effect ended (to find the entities that name it as their owner). -> the dead, in the order found; the caller removes them.
    pub fn gc_dead(&self) -> Vec<String> {
        let mut work: Vec<String> = std::mem::take(&mut *self.gc_candidates.borrow_mut()).into_iter().collect();
        let owners = std::mem::take(&mut *self.gc_owners.borrow_mut());
        if !owners.is_empty() {
            for v in &self.virt_live { if let Some(e) = self.docs.get(v) { if self.embedded_owner(v, &e.cls).map_or(false, |o| owners.contains(o)) { work.push(v.clone()); } } }
        }
        let (mut dead, mut order): (HashSet<String>, Vec<String>) = (HashSet::new(), vec![]);
        while let Some(v) = work.pop() {
            if dead.contains(&v) || !self.virt_live.contains(&v) { continue; }
            if self.held(&v, &dead, &mut HashSet::new()) { continue; }
            dead.insert(v.clone());
            order.push(v.clone());
            let mut ts = vec![];
            if let Some(e) = self.docs.get(&v) { for x in e.props.values() { collect_refs(x, &mut ts); } }
            work.extend(ts);                                                                         // what it held may be free now
            let below = format!("{v}:");
            work.extend(self.virt_live.range(below.clone()..).take_while(|c| c.starts_with(&below)).cloned());   // and so may its children
            if let Some(ns) = Core::namespace_of_vm(&v) { work.extend(self.virt_live.range(ns.clone()..).take_while(|c| c.starts_with(&ns)).cloned()); }   // a retired Vm takes its namespace
        }
        order
    }

    /// Does this entity hold a live VIRTUAL entity by a `$ref` value? (Unloading it would drop the reference, and the virtual entity would be collected.)
    pub fn holds_virtual(&self, eid: &str) -> bool {
        if !self.ref_holders.contains_key(eid) { return false; }
        let Some(e) = self.docs.get(eid) else { return false };
        e.props.keys().any(|k| self.ref_of.get(&(eid.to_string(), k.clone())).map_or(false, |ts| ts.iter().any(|t| self.virt_live.contains(t))))
    }

    /// Why this loaded entity cannot be unloaded, or None when it can: a VIRTUAL class (RAM only: no row to come back to), a RESIDENT class (always loaded: packs,
    /// drivers, whatever a pack lists whole), a running effect (`running` is set while an effect is in flight). What a LIVE virtual entity holds by `$ref` is the host's
    /// check (`Host::unload_entity`): it reads the virtual entities, which the core's table does not index.
    pub fn pinned_reason(&self, eid: &str) -> Option<String> {
        let e = self.docs.get(eid)?;
        match self.storage.read().unwrap_or_else(|x| x.into_inner()).get(&e.cls).copied().unwrap_or(Storage::Lazy) {
            Storage::Virtual => return Some(format!("pinned: class {} is virtual (RAM only, no stored row to load it back from)", e.cls)),
            Storage::Resident => return Some(format!("pinned: class {} is resident (always loaded)", e.cls)),
            Storage::Lazy => {}
        }
        if e.props.get("running").map_or(false, |v| !v.is_null()) { return Some("pinned: running (an effect is in flight)".into()); }
        if self.holds_virtual(eid) { return Some("pinned: holds a live virtual entity by a $ref".into()); }
        None
    }

    /// UNLOAD a loaded entity: it leaves the engine (its properties, its place in the load order, what the engine remembers about its last evaluations) and is noted in
    /// `unloaded` with its class, so the next reference loads it from its stored row. No value changes and nothing is written (the host's store is written through, so
    /// the row is already what the entity was). -> whether it was loaded.
    pub fn unload(&mut self, eid: &str) -> bool {
        let Some((cls, parents, scratch)) = self.docs.get(eid).map(|e| (e.cls.clone(), e.props.get("parents").cloned(), e.props.get("scratch") == Some(&serde_json::Value::Bool(true)))) else { return false };
        self.remove(eid);
        if !scratch { self.evicted.insert(eid.to_string(), (cls.clone(), parents)); }
        self.seen.remove(eid);
        self.state.remove(eid);
        self.forget_evaluations(eid);
        self.unloaded.insert(eid.to_string(), cls);
        true
    }

    /// What the engine remembers of an entity's last evaluations (the reasons of its null getters, its null marks, its locals, what its getters read) leaves with the entity: by an unload
    /// and by a destroy alike (a destroyed one left them behind for ever: a web request is an entity retired once answered, and each left ~500 rows, the memory of Memo grew with every request).
    fn forget_evaluations(&mut self, eid: &str) {
        let lo = (eid.to_string(), String::new());
        let keys: Vec<(String, String)> = self.why.range(lo.clone()..).take_while(|(k, _)| k.0 == eid).map(|(k, _)| k.clone()).collect();
        for k in keys { self.why.remove(&k); }
        let keys: Vec<(String, String)> = self.nulled.range(lo.clone()..).take_while(|(e, _)| e == eid).cloned().collect();
        for k in keys { self.nulled.remove(&k); }
        let keys: Vec<(String, String)> = self.locals.range(lo.clone()..).take_while(|(k, _)| k.0 == eid).map(|(k, _)| k.clone()).collect();
        for k in keys { self.locals.remove(&k); }
        let keys: Vec<(String, String)> = self.getter_reads.range(lo..).take_while(|(k, _)| k.0 == eid).map(|(k, _)| k.clone()).collect();
        for k in keys { self.getter_reads.remove(&k); }
    }

    fn eids(&self) -> Vec<String> {
        self.order.iter().flatten().cloned().collect()
    }

    /// A write heard (the host's listener): the mirror follows it, and it is queued.
    /// `born`: the entity's content on a birth (cls, props, position).
    pub fn hear(&mut self, w: Write, born: Option<(String, Map<String, J>, Option<Vec<f64>>)>, now: f64) {
        if w.prop.is_empty() {
            if w.new.is_null() {
                if let Some(c) = self.docs.get(&w.eid).map(|e| e.cls.clone()) { self.vectors.remove(&c, &w.eid); }   // a destroyed entity takes its vector with it (an unload, which is not this, does not)
                self.remove(&w.eid);
                self.seen.remove(&w.eid);
                self.state.remove(&w.eid);
                self.forget_evaluations(&w.eid);
            } else if let Some((cls, props, pos)) = born {
                let keys: Vec<String> = props.keys().cloned().collect();
                self.load(w.eid.clone(), cls, props, pos, now);
                self.stamp_changed(&w.eid, keys, now);
            }
        } else if self.docs.contains_key(&w.eid) {
            // a MAPPED class's `v` goes to the vector store; the entity keeps the summary text (the row never holds the numbers)
            let mut kept: Option<J> = None;
            if w.prop == VECTOR_PROP {
                let cls = self.docs.get(&w.eid).map(|e| e.cls.clone()).unwrap_or_default();
                if self.is_mapped(&cls) {
                    match crate::vecstore::words_of_compact(&w.new) {
                        Some(Ok(words)) => { if self.vectors.put(&cls, &w.eid, &words).is_ok() { kept = Some(crate::vecstore::summary(words.len())); } }
                        _ if w.new.is_null() => { self.vectors.remove(&cls, &w.eid); }
                        _ => {}
                    }
                }
            }
            let newv: &J = kept.as_ref().unwrap_or(&w.new);
            if let Some(e) = self.docs.get(&w.eid) { e.touched.store(self.bump(), std::sync::atomic::Ordering::Relaxed); }   // a write is a touch
            if w.prop != "position" { self.set_refs(&w.eid, &w.prop, if newv.is_null() { None } else { Some(newv) }); }
            if w.prop != "position" {
                let old = self.docs.get(&w.eid).and_then(|e| e.props.get(&w.prop).cloned());
                self.reindex(&w.eid, &w.prop, old.as_ref(), if newv.is_null() { None } else { Some(newv) });
            }
            if w.prop == "parents" || w.prop == "scratch" {
                if let Some(o) = self.docs.get(&w.eid) { self.inst_touch(&o.cls, o.props.get("parents")); self.inst_touch(&o.cls, if w.prop == "parents" { Some(newv) } else { o.props.get("parents") }); }
            }
            self.bump_version();
            let e = self.docs.get_mut(&w.eid).unwrap();
            // a write that sets what the entity already holds changes nothing: it is not logged (the peers are not told) and does not move the property's time
            if w.prop != "position" && !e.props.get(&w.prop).map_or(newv.is_null(), |o| o == newv) {
                self.log.note(&w.eid);
                self.changed.entry(w.eid.clone()).or_default().insert(w.prop.clone(), now);
            }
            if w.prop == "position" {
                e.pos = match newv { J::Array(a) => Some(a.iter().map(f).collect()), _ => None };
            } else if newv.is_null() {
                e.props.remove(&w.prop);
            } else {
                e.props.insert(w.prop.clone(), newv.clone());
            }
        }
        if !(w.prop.is_empty() && w.new.is_null()) && !w.writer.starts_with("trigger:") {
            self.seen.insert(w.eid.clone(), now);
        }
        if !self.queue_writes { return; }
        if self.q.len() >= QUEUE_MAX {
            self.q.pop_front();
            self.dropped += 1;
        }
        self.q.push_back(w);
    }

    /// The properties an entity was born with changed at `now` (the first value is a change).
    pub fn stamp_changed(&mut self, eid: &str, props: impl IntoIterator<Item = String>, now: f64) {
        let m = self.changed.entry(eid.to_string()).or_default();
        for p in props { m.insert(p, now); }
    }
    /// The times a stored row kept for its properties (a restore or a lazy load).
    pub fn set_changed(&mut self, eid: &str, times: &Map<String, J>) {
        let m: HashMap<String, f64> = times.iter().filter_map(|(k, v)| v.as_f64().map(|t| (k.clone(), t))).collect();
        if !m.is_empty() { self.changed.insert(eid.to_string(), m); }
    }

    /// Drop an entity's mirror only (the learner's candidates): the class answers are made again.
    pub fn drop_doc(&mut self, eid: &str) { self.bump_version(); self.log.note(eid); if let Some(o) = self.docs.get(eid) { self.inst_touch(&o.cls, o.props.get("parents")); } self.docs.remove(eid); }

    pub fn set_cls(&mut self, eid: &str, cls: String) {
        self.bump_version();
        self.log.note(eid);
        if let Some(o) = self.docs.get(eid) { self.inst_touch(&o.cls, o.props.get("parents")); self.inst_touch(&cls, o.props.get("parents")); }
        if let Some(e) = self.docs.get_mut(eid) { e.cls = cls; }
    }

    /// How many times `instances(<class>)` walked every loaded entity (the cache misses): a count of work, for the tests (no clock).
    pub fn inst_scans(&self) -> u64 { self.inst_scans.load(std::sync::atomic::Ordering::Relaxed) }

    /// An entity of this class list arrived, left or changed: forget the cached `instances(...)` answers it can be in (the root `entity`, its eid class, or any class it names), and only those.
    fn inst_touch(&self, ent_cls: &str, parents: Option<&J>) {
        let mut c = self.inst_cache.borrow_mut();
        if c.is_empty() { return; }
        c.retain(|k, _| !(k == "entity" || ent_cls.eq_ignore_ascii_case(k) || classes_hit(ent_cls, parents, k)));
    }

    pub fn queued(&self) -> usize { self.q.len() }

    // ---- triggers ------------------------------------------------------------------------------
    pub fn set_triggers(&mut self, trs: Vec<Trig>) {
        self.by_prop.clear();
        self.always.clear();
        for t in &trs {
            let Some(sp) = &t.spec else { continue };
            let kinds: HashSet<String> = sp.when.iter().map(|a| s(&a[0])).collect();
            if kinds.contains("every") { continue; }
            if kinds.contains("changed") && !kinds.contains("pos") && !kinds.contains("around") {
                let a = sp.when.iter().find(|a| s(&a[0]) == "changed").unwrap();
                let p = rpart(&s(&a[1])).1.to_string();
                self.by_prop.entry(p).or_default().insert(t.eid.clone());
            } else {
                self.always.insert(t.eid.clone());
            }
        }
        self.triggers = trs;
    }

    pub fn forget_state(&mut self, eid: &str) { self.state.remove(eid); }

    fn relevant(&self, prop: &str, written: &str) -> Vec<usize> {
        let empty = HashSet::new();
        let want = self.by_prop.get(prop).unwrap_or(&empty);
        self.triggers.iter().enumerate()
            .filter(|(_, t)| (self.always.contains(&t.eid) || want.contains(&t.eid)) && t.eid != written)
            .map(|(i, _)| i).collect()
    }

    // ---- binding -------------------------------------------------------------------------------
    fn parents_of(props: &Map<String, J>) -> Vec<String> {
        match props.get("parents") {
            Some(J::Array(a)) => a.iter().filter(|x| !x.is_null() && x.as_str() != Some("")).map(s).collect(),
            _ => match props.get("parent") { Some(p) if !p.is_null() && p.as_str() != Some("") => vec![s(p)], _ => vec![] },
        }
    }

    fn isa(&self, host: &dyn Host, eid: &str, cls: &str, memo: &mut Memo) -> bool {
        let c = cls.to_lowercase();
        let key = (eid.to_string(), c.clone());
        if let Some(v) = memo.isa.get(&key) { return *v; }
        let Some(e) = self.docs.get(eid) else { return false };
        let mut ok = e.in_classes(&c);   // the class list: a kind named there binds with no ISA parent entity
        if !ok {
            let suffix = format!(":{}", c);
            let mut seen: HashSet<String> = HashSet::from([eid.to_string()]);
            let mut queue: VecDeque<String> = Self::parents_of(&e.props).into();
            let mut hops = 0;
            while let Some(pid) = queue.pop_front() {
                if hops >= ANCESTOR_HOPS { break; }
                hops += 1;
                if seen.contains(&pid) { continue; }
                seen.insert(pid.clone());
                let aid = if self.docs.contains_key(&pid) { Some(pid.clone()) } else { host.resolve(&pid) };
                let Some(aid) = aid else { continue };
                let Some(anc) = self.docs.get(&aid) else { continue };
                let name = anc.props.get("name").map(|n| s(n).to_lowercase()).unwrap_or_default();
                if aid.to_lowercase().ends_with(&suffix) || name == c { ok = true; break; }
                queue.extend(Self::parents_of(&anc.props));
            }
        }
        memo.isa.insert(key, ok);
        ok
    }

    fn lookup(&self, host: &dyn Host, r: &str) -> Option<String> {
        if self.docs.contains_key(r) { return Some(r.to_string()); }
        host.resolve_exact(r)
    }

    fn dispatches(&self, host: &dyn Host, eid: &str, atom: &[J], memo: &mut Memo) -> bool {
        let key = (eid.to_string(), s(&atom[2]));
        let m = match memo.disp.get(&key) { Some(m) => m.clone(), None => { let m = host.dispatch(eid, &s(&atom[2])); memo.disp.insert(key, m.clone()); m } };
        m.as_deref() == Some(s(&atom[3]).as_str())
    }

    fn candidates(&self, host: &dyn Host, atom: &[J], memo: &mut Memo) -> Vec<String> {
        match s(&atom[0]).as_str() {
            "is" => self.lookup(host, &s(&atom[2])).into_iter().collect(),
            "dispatches" => self.eids().into_iter()
                .filter(|e| self.docs.get(e).map(|d| d.cls != CLASS).unwrap_or(false))
                .filter(|e| self.dispatches(host, e, atom, memo)).collect(),
            _ => {
                let k = s(&atom[2]).to_lowercase();
                if let Some(c) = memo.cands.get(&k) { return c.clone(); }
                let c: Vec<String> = self.eids().into_iter()
                    .filter(|e| self.docs.get(e).map(|d| d.cls != CLASS).unwrap_or(false))
                    .filter(|e| self.isa(host, e, &s(&atom[2]), memo)).collect();
                memo.cands.insert(k, c.clone());
                c
            }
        }
    }

    /// A field's read: one expression over named entities and extra values (fields.rs, #994 row 2).
    pub fn eval_json(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<J, String> {
        let mut env: HashMap<String, V> = vars.iter().map(|(k, e)| (k.to_string(), V::Ent(e.to_string()))).collect();
        for (k, v) in extra { env.insert(k.to_string(), expr::from_json(v)); }
        match self.eval(src, &env)? { V::Error(r) => Err(r.text()), v => expr::to_json(&v) }
    }

    /// The setter read log (see `rec_on`): one read, noted when recording is open.
    pub fn rec_read(&self, eid: &str, prop: &str) { if self.rec_on.load(std::sync::atomic::Ordering::Relaxed) { self.rec_reads.borrow_mut().push((eid.to_string(), prop.to_string())); } }
    /// Open the log (empty). `rec_end` closes it and returns what was read, sorted, each once.
    pub fn rec_begin(&self) { self.rec_reads.borrow_mut().clear(); self.rec_on.store(true, std::sync::atomic::Ordering::Relaxed); }
    pub fn rec_end(&self) -> Vec<(String, String)> { self.rec_on.store(false, std::sync::atomic::Ordering::Relaxed); let mut v = std::mem::take(&mut *self.rec_reads.borrow_mut()); v.sort(); v.dedup(); v }

    /// The value of an expression as the evaluator holds it: an Error stays one (the caller decides: a write of it is refused).
    pub fn eval_value(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<V, String> {
        let env = Self::env_of(vars, extra);
        self.eval(src, &env)
    }

    /// Record why a getter's value is null (or that it is not). A null's note is kept in `why`; a failure is NOT (it lives in the entity's `failed`,
    /// `Fields::set_failure`). Nested notes are the caller's.
    pub fn note_why(&mut self, key: &(String, String), note: Option<&Note>) {
        match note {
            Some(Note::Null(r)) => { self.why.insert(key.clone(), r.clone()); }
            _ => { self.why.remove(key); }
        }
    }

    /// Why (entity, property) is null: a failure's reason (the entity's `failed`) or a null's note.
    pub fn reason_of(&self, key: &(String, String)) -> Option<Reason> {
        self.docs.get(&key.0).and_then(|e| e.failure(&key.1)).or_else(|| self.why.get(key).cloned())
    }

    /// The engine's own built-ins that need the Core: `sql(query, args...)` (the store driver, store.rs). None: not one.
    /// Whether a class keeps its `v` in the native vector store (its owner pack declared it `MAPPED`).
    pub fn is_mapped(&self, cls: &str) -> bool { self.mapped.read().unwrap_or_else(|e| e.into_inner()).contains_key(cls) }
    /// Whether what a RULE writes to an entity of a MAPPED class is journalled (stamped outside): yes, unless its line says `derived` (`MAPPED <Class> f16 derived`).
    pub fn is_mapped_journalled(&self, cls: &str) -> bool { self.mapped.read().unwrap_or_else(|e| e.into_inner()).get(cls).map_or(false, |m| !m.ends_with(crate::vecstore::DERIVED)) }

    /// A write of `v` to an entity of a MAPPED class, checked and put in its COMPACT form (`{"$f16": base64}`), the one form the engine, the journal and a replay carry.
    /// Ok(None): the very same f16 values are stored already. Err: the reason it is refused (a text for the receipt). A null (clearing) passes. Nothing is stored here: `hear` does.
    pub fn vector_in(&self, eid: &str, new: &J) -> Result<Option<J>, String> {
        #[cfg(not(feature = "store"))]
        { let _ = (eid, new); return Err("v: the vector store is not available in the browser engine (it is native)".into()); }
        #[cfg(feature = "store")]
        {
            use crate::vecstore as vs;
            if new.is_null() { return Ok(Some(J::Null)); }
            let words = match new {
                J::Array(a) => vs::to_f16(a).map_err(|why| format!("{eid}.v: {why}"))?,
                o if o.is_object() => match vs::words_of_compact(o) { Some(r) => r.map_err(|why| format!("{eid}.v: {why}"))?, None => return Err(format!("{eid}.v is a list of numbers (got {o})")) },
                other => return Err(format!("{eid}.v is a list of numbers (got {})", if other.is_string() { "text".to_string() } else { other.to_string() })),
            };
            let cls = self.docs.get(eid).map(|e| e.cls.clone()).unwrap_or_else(|| class_of_eid(eid));
            if let Some(d) = self.vectors.dim(&cls) {
                if d != words.len() { return Err(format!("{eid}.v has {} numbers but the vectors of {cls} have {d} (the dimension is fixed by the first vector written)", words.len())); }
            }
            if self.vectors.get(&cls, eid) == Some(&words[..]) { return Ok(None); }
            Ok(Some(vs::compact_of(&words)))
        }
    }

    /// `<entity>.v` of a MAPPED class as a rule reads it: the list of floats, decoded from f16 (exact in f64); a null that says why when none is stored.
    pub fn vector_value(&self, cls: &str, eid: &str) -> V {
        match self.vectors.get(cls, eid) {
            Some(w) => V::List(w.iter().map(|h| V::Float(crate::vecstore::f16_to_f32(*h) as f64)).collect()),
            None => V::absent(format!("{eid}.v (no vector stored)")),
        }
    }

    /// `near(<list of numbers>, '<Class>', k)`: the k nearest instances of the class by cosine, best first, `{eid, score}` dicts, ties by eid. CPU, brute force (vecstore.rs).
    fn near(&self, a: &[V]) -> Result<V, String> {
        #[cfg(not(feature = "store"))]
        { let _ = a; return Err("near: not available in the browser engine (the vector store is native)".into()); }
        #[cfg(feature = "store")]
        {
            if a.len() != 3 { return Err("near(list, 'Class', k): a list of numbers, a class name and how many".into()); }
            let V::Str(cls) = &a[1] else { return Err("near(list, 'Class', k): the class is a name in quotes".into()) };
            let k = match &a[2] { V::Int(n) => *n, V::Float(f) if f.fract() == 0.0 => *f as i64, _ => return Err("near: k is a whole number".into()) };
            if k < 1 { return Err(format!("near: k is {k}, and it must be 1 or more")); }
            let V::List(items) = &a[0] else { return Err("near: the first argument is a list of numbers".into()) };
            let mut q: Vec<f32> = Vec::with_capacity(items.len());
            for (i, x) in items.iter().enumerate() {
                let f = match x { V::Int(n) => *n as f64, V::Float(f) => *f, _ => return Err(format!("near: item {i} of the query is not a number")) };
                if !f.is_finite() { return Err(format!("near: item {i} of the query is not finite")); }
                q.push(f as f32);
            }
            let Some(c) = self.vectors.class(cls).filter(|c| c.len() > 0) else { return Ok(V::nil(format!("empty: no vectors in class {cls}"))) };
            if q.len() != c.dim { return Err(format!("near: the query has {} numbers but the vectors of {cls} have {} (dimension)", q.len(), c.dim)); }
            if q.iter().all(|x| *x == 0.0) { return Err("near: the query is all zero: it has no direction to compare".into()); }
            Ok(V::List(c.near(&q, k as usize).into_iter().map(|(e, s)| V::Dict(vec![("eid".to_string(), V::Str(e)), ("score".to_string(), V::Float(s as f64))])).collect()))
        }
    }

    /// The value of a lazy getter of `eid.prop`, evaluated now, for the host's reads of a property (`Host::get`); None when no lazy getter answers it.
    pub fn lazy_get(&mut self, eid: &str, prop: &str) -> Option<serde_json::Value> {
        self.lazy_src(eid, prop)?;
        let src = format!("${{'{}'}}['{}']", eid.replace('\'', "\\'"), prop.replace('\'', "\\'"));
        self.eval_traced(&src, &[], &[], None, "host").0.ok()
    }
    /// The lazy getters (`Fields::lazy_handle`).
    pub fn set_lazy(&mut self, h: LazyMap) { self.lazy = h; }
    /// How many lazy getters have been computed so far (tests, and the stats).
    pub fn lazy_evals(&self) -> u64 { self.lazy_count.load(std::sync::atomic::Ordering::Relaxed) }
    /// The expression of the lazy getter that answers `eid.attr`, when the entity holds no value of its own for it: the nearest class of the entity that has one, else the root `Entity`.
    fn lazy_src(&self, eid: &str, attr: &str) -> Option<String> { self.lazy_src_c(eid, attr).map(|x| x.0) }
    /// The same, with whether the getter is `cached`.
    fn lazy_src_c(&self, eid: &str, attr: &str) -> Option<(String, bool)> {
        let t = self.lazy.table.read().unwrap_or_else(|e| e.into_inner());
        if t.is_empty() { return None; }
        let e = self.docs.get(eid)?;
        if e.props.get(attr).map_or(false, |j| !j.is_null()) { return None; }
        for c in e.class_names() { if let Some(s) = t.get(&(c.to_ascii_lowercase(), attr.to_string())) { return Some(s.clone()); } }
        t.get(&(e.cls.to_ascii_lowercase(), attr.to_string())).or_else(|| t.get(&("entity".to_string(), attr.to_string()))).cloned()
    }
    /// Evaluate a block of text for `eid` in the world `w` of the reader (`this` is the entity): a lazy getter's body, and `eval(entity, text)`. Recursion deeper than 32 (a block that evaluates itself) is an Error, not a crash.
    pub fn eval_block(&self, w: &dyn expr::World, eid: &str, src: &str, too_deep: &str) -> V {
        thread_local! { static DEPTH: std::cell::Cell<usize> = std::cell::Cell::new(0); }
        const MAX_DEPTH: usize = 32;
        let depth = DEPTH.with(|d| { d.set(d.get() + 1); d.get() });
        let v = if depth > MAX_DEPTH {
            V::err(too_deep)
        } else {
            let parsed = { let mut m = self.lazy_parsed.lock().unwrap_or_else(|e| e.into_inner()); if m.len() > 1024 { m.clear(); } m.entry(src.to_string()).or_insert_with(|| std::sync::Arc::new(expr::parse_block(src))).clone() };
            let env: HashMap<String, V> = std::iter::once(("this".to_string(), V::Ent(eid.to_string()))).collect();
            match &*parsed { Ok(node) => match expr::eval(node, &env, w) { Ok(v) => v, Err(e) => V::err(e) }, Err(e) => V::err(e.clone()) }
        };
        DEPTH.with(|d| d.set(d.get() - 1));
        v
    }

    /// Evaluate a lazy getter for `eid` in the world of the reader (`this` is the entity). A getter that reads itself, directly or through others, is an Error, not a crash.
    fn lazy_value(&self, w: &dyn expr::World, eid: &str, attr: &str, src: &str) -> V {
        let key = (eid.to_string(), attr.to_string());
        if let Some(v) = LAZY_MEMO.with(|m| m.borrow().get(&key).cloned()) { LAZY_MEMO_HITS.with(|h| h.set(h.get() + 1)); return v; }   // read again in the same evaluation: the value it had
        self.lazy_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let v = self.eval_block(w, eid, src, "a lazy getter reads itself (recursion deeper than 32): a lazy getter is computed where it is read, so it cannot depend on its own value; read the stored property it is built from");
        LAZY_MEMO.with(|m| m.borrow_mut().insert(key, v.clone()));
        v
    }

    /// The props of a definition exposed as an entity (`Getter:X:y`, `Setter:X:y:n`), or None when `eid` is not one (#1143).
    pub fn def_props(&self, eid: &str) -> Option<serde_json::Map<String, J>> {
        if !(eid.starts_with("Getter:") || eid.starts_with("Setter:")) { return None; }
        self.defs.read().unwrap_or_else(|e| e.into_inner()).get(eid).cloned()
    }
    /// The view of a pack of the packs folder (`Pack:<name>`), unless an entity of the name exists: what it is running, read-only; writing it makes the Pack entity that replaces the file's pack.
    fn pack_view(&self, eid: &str) -> Option<serde_json::Map<String, J>> {
        if !eid.starts_with("Pack:") || self.docs.contains_key(eid) { return None; }
        self.defs.read().unwrap_or_else(|e| e.into_inner()).get(eid).cloned()
    }
    /// Is `eid` a definition the engine exposes as an entity (read-only)?
    pub fn is_def(&self, eid: &str) -> bool { (eid.starts_with("Getter:") || eid.starts_with("Setter:")) && self.defs.read().unwrap_or_else(|e| e.into_inner()).contains_key(eid) }
    /// The ids of the exposed definitions that start with `prefix` (`Getter:` / `Setter:`).
    pub fn def_ids(&self, prefix: &str) -> Vec<String> {
        let d = self.defs.read().unwrap_or_else(|e| e.into_inner());
        d.range(prefix.to_string()..).take_while(|(k, _)| k.starts_with(prefix)).map(|(k, _)| k.clone()).collect()
    }
    /// A read of a property of an exposed definition: `eid`, `cls`, or what the view holds; a name it does not hold is an absent property, as on any entity.
    fn def_attr(&self, eid: &str, attr: &str) -> Option<V> {
        let p = self.def_props(eid).or_else(|| self.pack_view(eid))?;
        Some(match attr {
            "eid" => V::Str(eid.to_string()),
            "cls" => V::Str(class_of_eid(eid)),
            _ => match p.get(attr) { Some(j) => expr::from_json(j), None => V::Nil(Reason::Ent(format!("Absent:{eid}.{attr}"))) },
        })
    }

    pub fn native_call(&self, f: &str, a: &[V]) -> Option<Result<V, String>> {
        if f == "instances" {
            // every entity of a class (its eid class, or a kind in its `parents` list; not its ancestors'), in id order, as entities; an entity with `scratch = true` (the scaffolding of
            // one door call, e.g. the clifflet's own packs) is not listed: a block sees the field as it was, not its own scaffolding
            let Some(V::Str(c)) = a.first() else { return Some(Err("instances(class): a class name".into())) };
            // `instances('<ns>::Class')`: the entities of a class in ANOTHER namespace are what its owner lists: a read of `<ns>::#list:Class`.ids (pending until the owner answers), each id spelled in the owner's namespace
            if let Some(key) = self.foreign_list_key(c) {
                let ns = key.split_once("::").map_or("", |x| x.0).to_string();
                if let Some(v) = self.foreign_read(&key, "ids") { return Some(Ok(v)); }
                return Some(Ok(match self.docs.get(&key).and_then(|d| d.props.get("ids")) {
                    Some(serde_json::Value::Array(ids)) => V::List(ids.iter().filter_map(|i| i.as_str()).map(|i| V::Ent(format!("{ns}::{i}"))).collect()),
                    _ => V::List(vec![]),
                }));
            }
            // `Entity` is the root every entity has: every LOADED entity (what the unload policy picks its coldest from)
            let key = c.to_ascii_lowercase();
            let hit = self.inst_cache.borrow().get(&key).cloned();
            let ids = match hit {
                Some(v) => v,
                None => {
                    let mut ids: Vec<String> = self.docs.iter().filter(|(_, e)| (c.eq_ignore_ascii_case("Entity") || e.cls == *c || e.in_classes(c)) && e.props.get("scratch") != Some(&serde_json::Value::Bool(true))).map(|(k, _)| k.clone()).collect();
                    // what the memory policy took out is still in the class (the root `Entity` is the loaded ones: the policy picks its coldest from it)
                    if !c.eq_ignore_ascii_case("Entity") { ids.extend(self.evicted.iter().filter(|(_, (ec, ep))| ec == c || classes_hit(ec, ep.as_ref(), c)).map(|(k, _)| k.clone())); }
                    ids.sort();
                    let v = std::sync::Arc::new(ids);
                    self.inst_scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.inst_cache.borrow_mut().insert(key, v.clone());
                    v
                }
            };
            let mut ids: Vec<String> = ids.to_vec();
            if c.eq_ignore_ascii_case("Getter") || c.eq_ignore_ascii_case("Setter") { ids.extend(self.def_ids(&format!("{}:", if c.eq_ignore_ascii_case("Getter") { "Getter" } else { "Setter" }))); }   // the definitions exposed as entities (#1143)
            if c.eq_ignore_ascii_case("Pack") {   // the packs of the packs folder read as entities too
                let d = self.defs.read().unwrap_or_else(|e| e.into_inner());
                ids.extend(d.range("Pack:".to_string()..).take_while(|(k, _)| k.starts_with("Pack:")).map(|(k, _)| k.clone()).filter(|k| !self.docs.contains_key(k)));
                ids.sort();
            }
            return Some(Ok(V::List(ids.iter().map(|k| V::Ent(k.clone())).collect())));
        }
        if f == "near" { return Some(self.near(a)); }
        if f != "sql" && f != "jsonl" && f != "read" && f != "listdir" && f != "stat" { return None; }
        // a setter runs once, when something is written: it can't wait for a query's rows. A getter reads sql(...)
        // (it recomputes when the rows arrive) and the setter reads the getter's field.
        Some(Err("sql(...) is read in getters: a setter reads the getter's field".into()))
    }

    /// A getter's `sql(query, args...)`: the rows when they are in, None while the query runs (the getter is dirty
    /// again when they arrive: the read key returned). The query never runs under the engine's lock (store.rs).
    /// `json_extract(body, '$.props.<name>')` where `<name>` is a GETTER of a class the query asks for (a quoted class name in the text or a string argument that names a class): a getter's value is
    /// computed, never in the stored row, so the column is null for every row and a reader that waits on it waits forever. The reason names the way out.
    fn computed_in_sql(&self, q: &str, args: &[serde_json::Value]) -> Option<String> {
        const KEY: &str = "$.props.";
        if !q.contains(KEY) { return None; }
        let mut names: Vec<&str> = vec![];
        let mut rest = q;
        while let Some(i) = rest.find(KEY) {
            let tail = &rest[i + KEY.len()..];
            let n = tail.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
            if n > 0 && !names.contains(&&tail[..n]) { names.push(&tail[..n]); }
            rest = &tail[n..];
        }
        if names.is_empty() { return None; }
        let mut words: Vec<String> = args.iter().filter_map(|a| a.as_str().map(String::from)).collect();
        let mut cur = String::new(); let mut quote: Option<char> = None;
        for c in q.chars() {
            match quote {
                Some(o) if c == o => { words.push(std::mem::take(&mut cur)); quote = None; }
                Some(_) => cur.push(c),
                None if c == '\'' || c == '"' => quote = Some(c),
                None => {}
            }
        }
        let m = self.members.read().unwrap_or_else(|x| x.into_inner());
        for w in &words {
            let Some((cls, (getters, _))) = m.iter().find(|(k, _)| k.eq_ignore_ascii_case(w)) else { continue };
            if let Some(n) = names.iter().find(|n| getters.iter().any(|g| g == **n)) {
                return Some(format!("sql: `{n}` is computed by a getter of {cls}, so it is not in the stored row (json_extract of it is null for every row): select k, then read it from each entity, `${{r['k']}}['{n}']`; read the property, do not select it"));
            }
        }
        None
    }

    pub fn sql_request(&self, asker: &str, a: &[V]) -> (Result<V, String>, Option<String>) {
        let Some(V::Str(q)) = a.first() else { return (Err("sql(query, args...): the query is a string".into()), None) };
        let args = match a[1..].iter().map(expr::to_json).collect::<Result<Vec<_>, _>>() { Ok(v) => v, Err(e) => return (Err(e), None) };
        if let Some(why) = self.computed_in_sql(q, &args) { return (Err(why), None); }
        #[cfg(feature = "store")]
        {
            let Some(st) = &self.store else { return (Err("sql: no store attached to this field".into()), None) };
            let k = crate::store::scoped(asker, &crate::store::key(q, &args));
            match st.request(asker, q, &args) {
                crate::store::Poll::Ready(r) => (r.map(|rows| V::List(rows.iter().map(expr::from_json).collect())), Some(k)),
                crate::store::Poll::Pending => (Ok(V::pending(format!("sql({})", q.chars().take(48).collect::<String>()))), Some(k)),
            }
        }
        #[cfg(not(feature = "store"))]
        { let _ = (asker, q, args); (Err("sql: this build has no store driver".into()), None) }
    }

    /// A slow host function (Host::call_later): asked like a query, on its own thread, never under the engine's lock.
    /// Each function has its own slot per getter (a getter may chain recall -> rerank); a newer call of the same
    /// function by the same getter drops the older one's answer. Without a store attached it runs in the round.
    pub fn host_request(&self, asker: &str, f: &str, args_json: &str, job: HostJob) -> (Result<V, String>, Option<String>) {
        let fname = f.to_string();
        let parse = move |s: String| serde_json::from_str::<J>(&s).map_err(|e| format!("{}: {}", fname, e));
        #[cfg(feature = "store")]
        {
            if let Some(st) = &self.store {
                let slot = format!("{}\u{0}{}", asker, f);
                let key = format!("\u{3}{}\u{0}{}", f, args_json);
                let k = crate::store::scoped(&slot, &key);
                let f2 = f.to_string();
                let run = Box::new(move || -> Result<Vec<J>, String> {
                    job().map_err(|e| format!("{}: {}", f2, e)).and_then(|s| parse(s).map(|j| vec![j]))
                });
                return match st.request_job(&slot, key, true, run) {
                    crate::store::Poll::Ready(r) => (r.map(|mut rows| rows.pop().map(|j| expr::from_json(&j)).unwrap_or(V::None)), Some(k)),
                    crate::store::Poll::Pending => (Ok(V::pending(format!("{}(...)", f))), Some(k)),
                };
            }
        }
        let _ = asker;
        (job().map_err(|e| format!("{}: {}", f, e)).and_then(|s| parse(s)).map(|j| expr::from_json(&j)), None)
    }

    /// A getter's `jsonl(name)`: the seat's JSON-lines file, asked like a query.
    pub fn jsonl_request(&self, asker: &str, a: &[V]) -> (Result<V, String>, Option<String>) {
        let Some(V::Str(name)) = a.first() else { return (Err("jsonl(name): a file name".into()), None) };
        #[cfg(feature = "store")]
        {
            let Some(st) = &self.store else { return (Err("jsonl: no store attached to this field".into()), None) };
            let k = crate::store::scoped(asker, &crate::store::jsonl_key(name));
            match st.request_jsonl(asker, name) {
                crate::store::Poll::Ready(r) => (r.map(|rows| V::List(rows.iter().map(expr::from_json).collect())), Some(k)),
                crate::store::Poll::Pending => (Ok(V::pending(format!("jsonl({name})"))), Some(k)),
            }
        }
        #[cfg(not(feature = "store"))]
        { let _ = (asker, name); (Err("jsonl: this build has no store driver".into()), None) }
    }

    /// A getter's `read(path)` / `listdir(path)` / `stat(path)` (drivers.rs): the answer when it's in, None while it's
    /// read.
    pub fn fs_request(&self, asker: &str, f: &str, a: &[V]) -> (Result<V, String>, Option<String>) {
        let Some(V::Str(path)) = a.first() else { return (Err(format!("{}(path): a path", f)), None) };
        let range = match (f, a.len()) {
            (_, 1) => None,
            ("read", 2 | 3) => {
                let from = match &a[1] { V::Int(i) => *i, v => return (Err(format!("read(path, from, len): from is a whole number of bytes, got a {}", expr::kind_word(v))), None) };
                let len = match a.get(2) { None | Some(V::None) => None, Some(V::Int(l)) if *l >= 0 => Some(*l as u64), Some(v) => return (Err(format!("read(path, from, len): len is a non-negative whole number of bytes, got a {}", expr::kind_word(v))), None) };
                Some((from, len))
            }
            _ => return (Err(format!("{}(path): takes a path{}", f, if f == "read" { " and, to read a range, the byte offset and the length" } else { "" })), None),
        };
        #[cfg(feature = "store")]
        {
            let Some(st) = &self.store else { return (Err(format!("{}: no drivers attached to this field", f)), None) };
            let k = crate::store::scoped(asker, &crate::drivers::key(st, f, path, range));
            match crate::drivers::request(st, asker, f, path, range) {
                crate::store::Poll::Ready(r) => (r.map(|mut rows| rows.pop().map(|j| expr::from_json(&j)).unwrap_or(V::None)), Some(k)),
                crate::store::Poll::Pending => (Ok(V::pending(format!("{}({})", f, path))), Some(k)),
            }
        }
        #[cfg(not(feature = "store"))]
        { let _ = (asker, path, range); (Err(format!("{}: this build has no drivers", f)), None) }
    }

    /// The drivers' effects' receipts since the last round: (entity, verb, receipt).
    pub fn effect_receipts(&self) -> Vec<(String, String, J)> {
        #[cfg(feature = "store")]
        { if let Some(st) = &self.store {
            let r = st.take_receipts();
            // an effect's work on an entity is over: it may be garbage now, and so may what only it held (a command's chunks)
            for (eid, _, _) in &r { self.gc_candidates.borrow_mut().insert(eid.clone()); self.gc_owners.borrow_mut().insert(eid.clone()); }
            return r;
        } }
        vec![]
    }

    /// The entities the HTTP door pushed since the last round: (eid, class, properties).
    pub fn inbound(&self) -> Vec<(String, String, Map<String, J>)> {
        #[cfg(feature = "store")]
        { if let Some(st) = &self.store { return st.take_inbound(); } }
        vec![]
    }

    /// The queries whose rows arrived since the last round (their getters are dirty).
    pub fn sql_ready(&self) -> Vec<String> {
        #[cfg(feature = "store")]
        { if let Some(st) = &self.store { return st.take_ready(); } }
        vec![]
    }

    fn env_of(vars: &[(&str, &str)], extra: &[(&str, J)]) -> HashMap<String, V> {
        let mut env: HashMap<String, V> = vars.iter().map(|(k, e)| (k.to_string(), V::Ent(e.to_string()))).collect();
        for (k, v) in extra { env.insert(k.to_string(), expr::from_json(v)); }
        env
    }

    /// The key a nested reasoned null of (eid, prop) is remembered under in `why`: the property, a NUL, the path.
    fn nested_key(prop: &str, path: &str) -> String { format!("{prop}\u{0}{path}") }
    /// A getter stored a list or a dict: remember the reasoned nulls inside it (JSON keeps them plain), replacing what the last value had.
    pub fn set_nested(&mut self, eid: &str, prop: &str, nulls: Vec<(String, Reason)>) {
        let lo = (eid.to_string(), Self::nested_key(prop, ""));
        let old: Vec<(String, String)> = self.why.range(lo..).take_while(|(k, _)| k.0 == eid && k.1.starts_with(&format!("{prop}\u{0}"))).map(|(k, _)| k.clone()).collect();
        for k in old { self.why.remove(&k); }
        for (path, r) in nulls { self.why.insert((eid.to_string(), Self::nested_key(prop, &path)), r); }
    }
    /// A read of a stored list or dict: the reasoned nulls inside it come back.
    fn overlay_nested(&self, eid: &str, prop: &str, v: &mut V) {
        let pre = format!("{prop}\u{0}");
        let lo = (eid.to_string(), pre.clone());
        let nulls: Vec<(String, Reason)> = self.why.range(lo..).take_while(|(k, _)| k.0 == eid && k.1.starts_with(&pre)).map(|(k, r)| (k.1[pre.len()..].to_string(), r.clone())).collect();
        if !nulls.is_empty() { expr::overlay_nulls(v, &nulls); }
    }

    /// A FOR's list (#994): each item an entity (bound as one) or a value; None is the empty list.
    pub fn eval_items(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<Vec<Item>, String> {
        let env = Self::env_of(vars, extra);
        match self.eval(src, &env)? {
            V::List(l) => l.into_iter().map(|v| match v { V::Ent(e) => Ok(Item::Ent(e)), v => expr::to_json(&v).map(Item::Val) }).collect(),
            V::None | V::Nil(_) => Ok(vec![]),
            V::Error(r) => Err(r.text()),
            other => Err(format!("not a list ({})", expr::to_json(&other).map(|j| j.to_string()).unwrap_or_else(|_| "an entity".into()))),
        }
    }

    /// A setter local's value: an entity (bound as one) or a value (a null stays null).
    pub fn eval_item(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<Item, String> {
        let env = Self::env_of(vars, extra);
        match self.eval(src, &env)? { V::Ent(e) => Ok(Item::Ent(e)), V::Error(r) => Err(r.text()), v => expr::to_json(&v).map(Item::Val) }
    }

    /// A write's target: an entity, or the id of one (a string).
    pub fn eval_ref(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Option<String> {
        self.eval_target(src, vars, extra).ok()
    }

    /// `eval_ref`, with the reason when there is no entity (a null key's own reason, an error).
    pub fn eval_target(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<String, String> {
        let env = Self::env_of(vars, extra);
        match self.eval(src, &env) {
            Ok(V::Ent(e)) | Ok(V::Str(e)) => Ok(e),
            Ok(V::Nil(r)) | Ok(V::Error(r)) => Err(r.text()),
            Ok(V::None) => Err("error: the target is null".into()),
            Ok(_) => Err("error: the target of a write is an entity or the id of one".into()),
            Err(e) => Err(format!("error: {}", e)),
        }
    }

    /// A constructor `Class(name: value, ...)` or `make(cls, props)`: its class and its arguments' values (a null argument is `null`).
    pub fn eval_ctor(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, J)]) -> Result<(String, Vec<(String, J)>), String> {
        let env = Self::env_of(vars, extra);
        let value = |what: &str, node: &Node| -> Result<V, String> {
            let v = expr::eval(node, &env, &View { core: self }).map_err(|e| format!("{}: {}", what, e))?;
            if let V::Error(r) = &v { return Err(format!("refused: {} is an Error ({}); an Error is never stored", what, r)); }
            Ok(v)
        };
        let node = expr::parse_ctor(src)?;
        let (cls, named): (String, Vec<(String, V)>) = match &node {
            Node::Ctor(cls, args) => {
                let mut out = vec![];
                for (name, node) in args { out.push((name.clone(), value(&format!("{}({}: ...)", cls, name), node)?)); }
                (cls.clone(), out)
            }
            Node::Call(_, a) => {
                let cls = match value("make(cls, ...)", &a[0])? { V::Str(c) if !c.is_empty() => c, v => return Err(format!("make(cls, props): the class is a text (a class name), got {}", describe(&v))) };
                match value(&format!("make({}, props)", cls), &a[1])? {
                    V::Dict(d) => (cls, d),
                    v => return Err(format!("make({}, props): the props are a dict, got {}", cls, describe(&v))),
                }
            }
            _ => unreachable!("parse_ctor gives a constructor or a make"),
        };
        let mut out = vec![];
        for (name, v) in named { out.push((name.clone(), expr::to_json(&v).map_err(|e| format!("{}({}: ...): {}", cls, name, e))?)); }
        Ok((cls, out))
    }

    /// Is the entity of this class (its own, or an ancestor's)?
    pub fn is_a(&self, host: &dyn Host, eid: &str, cls: &str) -> bool {
        self.isa(host, eid, cls, &mut Memo::default())
    }

    fn env(b: &Binding) -> HashMap<String, V> {
        b.iter().map(|(k, e)| (k.clone(), V::Ent(e.clone()))).collect()
    }

    fn eval(&mut self, src: &str, env: &HashMap<String, V>) -> Result<V, String> {
        for _ in 0..FAULT_RETRIES {
            LAZY_MEMO.with(|m| m.borrow_mut().clear());
            let r = {
                let parsed = self.cache.borrow_mut().get(src);
                match &*parsed {
                    Ok(node) => { let n: &Node = node; expr::eval(n, env, &View { core: self }) }
                    Err(e) => Err(e.clone()),
                }
            };
            if !self.fault_now() { return r; }   // the read found nothing but the store has it: it is loaded now, and the evaluation is done again on it
        }
        Err("a read keeps asking for stored entities that are not loaded".into())
    }

    /// Entities an evaluation looked for and did not find, though the store has them (`wanted`): load them NOW (a lazy class loads on first reference), as the store holds
    /// them (a getter's stored value too: the read is right away, and the getters of the entity recompute once it is registered, `Fields::complete_arrivals`). -> whether any loaded.
    pub fn fault_now(&mut self) -> bool {
        if self.wanted.borrow().is_empty() { return false; }
        let wanted: Vec<String> = std::mem::take(&mut *self.wanted.borrow_mut()).into_iter().collect();
        let mut any = false;
        for e in wanted { any |= self.fault_one(&e); }
        any
    }

    /// Load one stored entity that is not loaded: its row into `docs`, noted in `arrived` for the field to register. -> whether it loaded.
    pub fn fault_one(&mut self, eid: &str) -> bool {
        if self.unloaded.remove(eid).is_none() { return false; }
        self.evicted.remove(eid);
        let Some(r) = self.loader.as_ref().and_then(|l| l(eid)) else { return false };
        self.updated.insert(eid.to_string(), r.updated);
        self.set_changed(eid, &r.changed);
        match r.born_by { Some(b) => { self.born_by.insert(eid.to_string(), b); } None => { self.born_by.remove(eid); } }
        let now = self.last_now;
        self.log.mute(true);   // the row is what the entity was when it was unloaded: no change for the links
        self.load(eid.to_string(), r.cls, r.props, None, now);
        self.log.mute(false);
        self.arrived.push(eid.to_string());
        true
    }

    /// Evaluate and return what it read (#994 getters). `vars` bind names to entities, `extra` to values.
    /// One evaluation of a text for a getter, through `&self`: what `eval_traced` does in one pass, without loading a stored entity the read found missing (`wanted` says which: the caller loads them and asks again) and without
    /// touching the engine's own state, so several of these can run on several threads against ONE `Core` (docs/waves.md, 5e). The store scope of the asker (`begin_eval`/`end_eval`) is the caller's.
    pub fn eval_traced_ro(&self, src: &str, vars: &[(&str, &str)], extra: &[(&str, serde_json::Value)], host: Option<&dyn Host>, asker: &str) -> RoEval {
        let mut env: HashMap<String, V> = vars.iter().map(|(k, e)| (k.to_string(), V::Ent(e.to_string()))).collect();
        for (k, v) in extra { env.insert(k.to_string(), expr::from_json(v)); }
        LAZY_MEMO.with(|m| m.borrow_mut().clear());
        let parsed = self.cache.borrow_mut().get(src);
        let tv = Traced { inner: View { core: self }, reads: std::cell::RefCell::new(vec![]), host, asker, pending: std::cell::Cell::new(0), waiting: std::cell::Cell::new(0) };
        let mut nil: Option<Note> = None;
        let mut nested = vec![];
        let mut locals = vec![];
        let r = match &*parsed {
            Ok(node) => {
                let n: &Node = node;
                let (r, l) = expr::eval_locals(n, &env, &tv);
                let r = r.map(|v| tv.settle(v));
                locals = l;
                r.and_then(|v| { match &v { V::Nil(why) => nil = Some(Note::Null(why.clone())), V::Error(why) => nil = Some(Note::Error(why.clone())), _ => {} } nested = expr::nested_nulls(&v); expr::to_json(&v) })
            }
            Err(e) => Err(e.clone()),
        };
        RoEval { r, reads: tv.reads.into_inner(), nil, locals, nested }
    }

    /// Whether a read looked for a stored entity that is not loaded (`wanted`): the evaluation that made it is not final.
    pub fn has_wanted(&self) -> bool { !self.wanted.borrow().is_empty() }

    pub fn eval_traced(&mut self, src: &str, vars: &[(&str, &str)], extra: &[(&str, serde_json::Value)], host: Option<&dyn Host>, asker: &str)
        -> (Result<serde_json::Value, String>, Vec<(String, String)>, Option<Note>, Vec<(String, V)>) {
        let mut env: HashMap<String, V> = vars.iter().map(|(k, e)| (k.to_string(), V::Ent(e.to_string()))).collect();
        for (k, v) in extra { env.insert(k.to_string(), expr::from_json(v)); }
        let mut tries = 0;
        #[cfg(feature = "store")]
        let managed = self.open_asker.as_deref() == Some(asker);   // a getter's whole evaluation (its arms, one `eval_traced` each) is ONE scope, opened by `Fields::compute`
        #[cfg(feature = "store")]
        if let Some(st) = &self.store { if !managed { st.begin_eval(asker); } }   // what this evaluation asks (sql, files, ...) is what the asker wants; the end lets go of the rest
        loop {
            LAZY_MEMO.with(|m| m.borrow_mut().clear());   // each evaluation (and each retry after a load) starts with nothing remembered of the lazy getters
            let (r, reads, nil, locals) = {
                let parsed = self.cache.borrow_mut().get(src);
                let tv = Traced { inner: View { core: self }, reads: std::cell::RefCell::new(vec![]), host, asker, pending: std::cell::Cell::new(0), waiting: std::cell::Cell::new(0) };
                let mut nil: Option<Note> = None;
                let mut nested = vec![];
                let mut locals = vec![];
                let r = match &*parsed {
                    Ok(node) => {
                        let n: &Node = node;
                        let (r, l) = expr::eval_locals(n, &env, &tv);
                let r = r.map(|v| tv.settle(v));
                        locals = l;
                        r.and_then(|v| { match &v { V::Nil(why) => nil = Some(Note::Null(why.clone())), V::Error(why) => nil = Some(Note::Error(why.clone())), _ => {} } nested = expr::nested_nulls(&v); expr::to_json(&v) })
                    }
                    Err(e) => Err(e.clone()),
                };
                let reads = tv.reads.into_inner();
                self.nested_last = nested;
                (r, reads, nil, locals)
            };
            tries += 1;
            if tries >= FAULT_RETRIES || !self.fault_now() {
                #[cfg(feature = "store")]
                if let Some(st) = &self.store { if !managed { st.end_eval(asker); } }
                return (r, reads, nil, locals);
            }   // loaded what it looked for: once more, on it
        }
    }

    fn bindings(&mut self, host: &dyn Host, sp: &Spec, memo: &mut Memo, fixed: Binding) -> Vec<Binding> {
        let mut out = vec![fixed];
        for a in &sp.wh {
            let kind = s(&a[0]);
            if kind != "isa" && kind != "is" && kind != "dispatches" { continue; }
            let Some(v) = var(&a[1]) else { continue };
            let mut nxt = Vec::new();
            for b in &out {
                if let Some(e) = bget(b, &v) {
                    if !self.docs.contains_key(e) { continue; }
                    let ok = match kind.as_str() {
                        "is" => self.candidates(host, a, memo).contains(e),
                        "dispatches" => self.dispatches(host, e, a, memo),
                        _ => self.isa(host, e, &s(&a[2]), memo),
                    };
                    if ok { nxt.push(b.clone()); }
                } else {
                    for e in self.candidates(host, a, memo) { nxt.push(bind_set(b, &v, &e)); }
                }
            }
            out = nxt;
        }
        let filters: Vec<String> = sp.wh.iter().filter(|a| s(&a[0]) == "filter").map(|a| s(&a[1])).collect();
        let mut res = Vec::new();
        'b: for b in out {
            let env = Self::env(&b);
            for fsrc in &filters {
                match self.eval(fsrc, &env) { Ok(v) if expr::truthy(&v) => {}, _ => continue 'b }
            }
            res.push(b);
        }
        res
    }

    fn vars_for(&self, host: &dyn Host, sp: &Spec, eid: &str, memo: &mut Memo) -> Vec<String> {
        let mut out = Vec::new();
        for a in &sp.wh {
            let kind = s(&a[0]);
            let hit = match kind.as_str() {
                "is" => self.lookup(host, &s(&a[2])).as_deref() == Some(eid),
                "isa" => self.isa(host, eid, &s(&a[2]), memo),
                "dispatches" => self.dispatches(host, eid, a, memo),
                _ => false,
            };
            if hit { if let Some(v) = var(&a[1]) { out.push(v); } }
        }
        out
    }

    fn rf(&self, host: &dyn Host, r: &J, b: &Binding) -> Option<String> {
        match var(r) { Some(v) => bget(b, &v).cloned(), None => self.lookup(host, &s(r)) }
    }

    fn pos(&self, eid: &Option<String>) -> Option<Vec<f64>> {
        eid.as_ref().and_then(|e| self.docs.get(e)).and_then(|d| d.pos.clone())
    }

    // ---- watchers ------------------------------------------------------------------------------
    fn level(&mut self, host: &dyn Host, a: &[J], b: &Binding, env: &HashMap<String, V>, st: &mut St, now: f64) -> Result<bool, String> {
        let verb = s(&a[0]);
        Ok(match verb.as_str() {
            "near" | "away" => {
                let (p, q) = (self.pos(&self.rf(host, &a[1], b)), self.pos(&self.rf(host, &a[2], b)));
                match (p, q) { (Some(p), Some(q)) => { let d = expr::dist(&p, &q); if verb == "near" { d <= f(&a[3]) } else { d >= f(&a[3]) } }, _ => false }
            }
            "above" | "below" => {
                let v = self.eval(&s(&a[1]), env)?;
                match v { V::Int(_) | V::Float(_) => { let x = match v { V::Int(i) => i as f64, V::Float(x) => x, _ => 0.0 }; if verb == "above" { x > f(&a[2]) } else { x < f(&a[2]) } }, _ => false }
            }
            "pos" => {
                let Some(p) = self.pos(&self.rf(host, &a[1], b)) else { return Ok(false) };
                match &st.stamp {
                    Some(stamp) if stamp.len() == p.len() => {
                        let d = p.iter().zip(stamp).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt();
                        if d > f(&a[2]) { st.stamp = Some(p); true } else { false }
                    }
                    _ => { st.stamp = Some(p); false }
                }
            }
            "vel" => match self.rf(host, &a[1], b) { Some(e) if self.docs.contains_key(&e) => host.vel(&e, now, f(&a[2])), _ => false },
            "align" => match self.rf(host, &a[1], b) { Some(e) if self.docs.contains_key(&e) => host.align(&e, f(&a[2])), _ => false },
            "around" => {
                let me = self.rf(host, &a[1], b);
                let Some(p) = self.pos(&me) else { return Ok(false) };
                let z = f(&a[2]);
                let mut within: Vec<String> = self.eids().into_iter()
                    .filter(|e| Some(e) != me.as_ref())
                    .filter(|e| self.docs.get(e).and_then(|d| d.pos.as_ref()).map(|q| expr::dist(&p, q) <= z).unwrap_or(false))
                    .collect();
                within.sort();
                let changed = st.within.as_ref().map(|w| *w != within).unwrap_or(false);
                st.within = Some(within);
                changed
            }
            "quiet" => match self.rf(host, &a[1], b).and_then(|e| self.seen.get(&e).copied()) { Some(last) => now - last >= f(&a[2]), None => false },
            _ => false,
        })
    }

    /// _consider: Ok(Some(firing)) when the trigger fires on this binding.
    fn consider(&mut self, host: &dyn Host, ti: usize, b: &Binding, now: f64, event: Option<&Write>, chain: &J) -> Result<Option<J>, String> {
        let teid = self.triggers[ti].eid.clone();
        let sp = self.triggers[ti].spec.clone().unwrap();
        let key = bkey(b);
        let mut st = self.state.get(&teid).and_then(|m| m.get(&key)).cloned().unwrap_or_default();
        let mut env = Self::env(b);
        if let Some(w) = event {
            env.insert("new".into(), expr::from_json(&w.new));
            env.insert("old".into(), expr::from_json(&w.old));
        }
        let ev: Vec<&Vec<J>> = sp.when.iter().filter(|a| matches!(s(&a[0]).as_str(), "changed" | "every")).collect();
        let mut level = true;
        let mut failed = None;
        for a in sp.when.iter().filter(|a| !matches!(s(&a[0]).as_str(), "changed" | "every")) {
            match self.level(host, a, b, &env, &mut st, now) {
                Ok(x) => level = level && x,
                Err(e) => { failed = Some(e); break; }
            }
        }
        let save = |core: &mut Core, st: St| { core.state.entry(teid.clone()).or_default().insert(key.clone(), st); };
        if let Some(e) = failed { save(self, st); return Err(e); }
        if let Some(a) = ev.first() {
            if s(&a[0]) == "changed" {
                let Some(w) = event else { save(self, st); return Ok(None) };
                let (head, prop) = { let t = s(&a[1]); let (h, p) = rpart(&t); (h.to_string(), p.to_string()) };
                if Some(w.eid.clone()) != self.rf(host, &J::String(head), b) || w.prop != prop { save(self, st); return Ok(None); }
            } else {
                if event.is_some() { save(self, st); return Ok(None); }
                if let Some(last) = st.every { if now - last < f(&a[1]) { save(self, st); return Ok(None); } }
                st.every = Some(now);
            }
            save(self, st);
            return Ok(if level { self.fire(host, ti, &sp, b, env, now, chain) } else { None });
        }
        let seeded = st.lv.is_some();
        let was = st.lv.unwrap_or(false);
        st.lv = Some(level);
        save(self, st);
        Ok(if seeded && level && !was { self.fire(host, ti, &sp, b, env, now, chain) } else { None })
    }

    /// A `changed` trigger's firing: what its write expression names comes from the live store, as in
    /// ch.py. A sweep doesn't keep these fresh (that would cost every sweep), so the cost lands here, per
    /// firing, and only for the entities the expression names.
    fn read_live(&mut self, host: &dyn Host, sp: &Spec, b: &Binding) {
        let names: HashSet<&str> = sp.expr.split(|c: char| !(c.is_alphanumeric() || c == '_')).collect();
        let position = names.contains("position");
        for (v, e) in b {
            if !names.contains(v.trim_start_matches('?')) { continue; }
            let Some(row) = host.live(e, position).and_then(|t| serde_json::from_str::<J>(&t).ok()) else { continue };
            let (Some(cls), Some(props)) = (row[0].as_str(), row[1].as_object()) else { continue };
            let pos = if position { row[2].as_array().map(|a| a.iter().map(f).collect()) } else { Some(vec![f64::NAN]) };
            self.refresh(e.clone(), cls.to_string(), Some(props.clone()), pos);
        }
    }

    fn fire(&mut self, host: &dyn Host, ti: usize, sp: &Spec, b: &Binding, env: HashMap<String, V>, now: f64, chain: &J) -> Option<J> {
        let (teid, mine) = (self.triggers[ti].eid.clone(), self.triggers[ti].mine);
        if mine && !self.learner { return None; } // self's triggers run only with a learner (its energy)
        let via: Vec<String> = chain.get("via").and_then(|v| v.as_array()).map(|a| a.iter().map(s).collect()).unwrap_or_default();
        if let Some(last) = via.iter().rposition(|x| *x == teid) {
            if !via[last + 1..].iter().any(|x| x == "self") {
                *self.refused.entry(teid).or_insert(0) += 1;
                return None;
            }
        }
        let (head, prop) = { let (h, p) = rpart(&sp.target); (h.to_string(), p.to_string()) };
        let target = self.rf(host, &J::String(head), b);
        let ok = target.as_ref().and_then(|e| self.docs.get(e)).map(|d| d.cls != CLASS).unwrap_or(false);
        if !ok {
            self.errors.insert(teid, format!("no target {:?}", sp.target));
            return None;
        }
        if env.contains_key("new") { self.read_live(host, sp, b); }
        let value = match self.eval(&sp.expr, &env).and_then(|v| expr::to_json(&v)) {
            Ok(v) => v,
            Err(e) => { let m: String = format!("{:?}: {}", sp.expr, e).chars().take(200).collect(); self.errors.insert(teid, m); return None; }
        };
        let via2: Vec<String> = if mine {
            vec!["self".to_string()]          // before self nothing matters to the rule (ch.py keeps the last one)
        } else {
            let mut v = via;
            v.push(teid.clone());
            v
        };
        let base = if chain.is_object() { chain.clone() } else {
            self.seq += 1;
            json!({"id": format!("field-{}-{}-{}", teid.rsplit(':').next().unwrap_or(""), (now * 1000.0) as i64, self.seq - 1), "root": "field"})
        };
        let mut ch = base.as_object().cloned().unwrap_or_default();
        ch.insert("via".into(), J::Array(via2.into_iter().map(J::String).collect()));
        let src = bget(b, "x").cloned().or_else(|| b.first().map(|(_, e)| e.clone())).or_else(|| target.clone());
        Some(json!({"trigger": teid, "eid": target, "prop": prop, "value": value, "chain": J::Object(ch), "from": src, "expr": sp.expr, "mine": mine}))
    }

    // ---- running -------------------------------------------------------------------------------
    fn start_unit_list(&mut self, host: &dyn Host, cur: &mut Cur) -> bool {
        // the current trigger's units; false: nothing to do for it
        let ti = cur.trs[cur.ti];
        if cur.w.is_some() {
            if let Some(t) = self.trace.as_mut() { t.push(self.triggers[ti].eid.clone()); }   // ch.py: _on_write called
        }
        let Some(sp) = self.triggers[ti].spec.clone() else { return false };
        let kinds: HashSet<String> = sp.when.iter().map(|a| s(&a[0])).collect();
        cur.units.clear();
        cur.binds.clear();
        match &cur.w {
            None => {
                if kinds.contains("changed") { return false; }
                cur.event = false;
                cur.units.push_back(Unit::All);
            }
            Some(w) => {
                if kinds.contains("every") { return false; }
                cur.event = kinds.contains("changed");
                if cur.event {
                    let a = sp.when.iter().find(|a| s(&a[0]) == "changed").unwrap();
                    let t = s(&a[1]);
                    let head = rpart(&t).0.to_string();
                    if !head.starts_with('?') {
                        if self.lookup(host, &head).as_deref() == Some(w.eid.as_str()) { cur.units.push_back(Unit::All); }
                        return !cur.units.is_empty();
                    }
                }
                let eid = w.eid.clone();
                for v in self.vars_for(host, &sp, &eid, &mut cur.memo) { cur.units.push_back(Unit::Fixed(v)); }
            }
        }
        !cur.units.is_empty()
    }

    /// Run until the next firing (Fire), the end of a write (Done), or nothing queued (Idle).
    pub fn step(&mut self, host: &dyn Host, now: f64, fallback: &J) -> Step {
        loop {
            let mut cur = match self.cur.take() {
                Some(c) => c,
                None => {
                    let Some(w) = self.q.pop_front() else { return Step::Idle };
                    let ent_ok = self.docs.get(&w.eid).map(|d| d.cls != CLASS).unwrap_or(false);
                    let trs = if ent_ok { self.relevant(&w.prop, &w.eid) } else { vec![] };
                    // ch.py: W.resume(chain) -- a write without a chain runs in the caller's
                    let chain = if w.chain.get("id").map(|i| !i.is_null() && i.as_str() != Some("")).unwrap_or(false) { w.chain.clone() } else { fallback.clone() };
                    Cur { w: Some(w), chain, now, trs, ti: 0, units: VecDeque::new(), binds: VecDeque::new(), event: false, started: false, memo: Memo::default() }
                }
            };
            match self.advance(host, &mut cur) {
                Some(Ok(firing)) => { self.cur = Some(cur); return Step::Fire(firing); }
                Some(Err(())) => { self.cur = Some(cur); continue; }
                None => { if let Some(w) = &cur.w { return Step::Done(w.seq); } return Step::Idle; }
            }
        }
    }

    pub fn start_sweep(&mut self, now: f64, chain: J) {
        let trs: Vec<usize> = (0..self.triggers.len()).collect();
        self.cur = Some(Cur { w: None, chain, now, trs, ti: 0, units: VecDeque::new(), binds: VecDeque::new(), event: false, started: false, memo: Memo::default() });
    }

    pub fn busy(&self) -> bool { self.cur.is_some() }

    /// Some(Ok(firing)): stop here; Some(Err): keep going; None: this cursor is finished.
    fn advance(&mut self, host: &dyn Host, cur: &mut Cur) -> Option<Result<J, ()>> {
        loop {
            if cur.ti >= cur.trs.len() { return None; }
            if !cur.started {
                cur.started = true;
                if !self.start_unit_list(host, cur) { cur.ti += 1; cur.started = false; continue; }
            }
            if cur.binds.is_empty() {
                let Some(u) = cur.units.pop_front() else { cur.ti += 1; cur.started = false; continue };
                let ti = cur.trs[cur.ti];
                let sp = self.triggers[ti].spec.clone().unwrap();
                let fixed = match (&u, &cur.w) { (Unit::Fixed(v), Some(w)) => vec![(v.clone(), w.eid.clone())], _ => vec![] };
                let mut memo = std::mem::take(&mut cur.memo);
                let bs = self.bindings(host, &sp, &mut memo, fixed);
                cur.memo = memo;
                cur.binds = bs.into();
                continue;
            }
            let b = cur.binds.pop_front().unwrap();
            let ti = cur.trs[cur.ti];
            let w = if cur.event { cur.w.clone() } else { None };
            let chain = cur.chain.clone();
            match self.consider(host, ti, &b, cur.now, w.as_ref(), &chain) {
                Ok(Some(firing)) => return Some(Ok(firing)),
                Ok(None) => {}
                Err(e) => {
                    let teid = self.triggers[ti].eid.clone();
                    self.errors.insert(teid, e.chars().take(200).collect());
                    cur.units.clear();
                    cur.binds.clear();   // one trigger failing: its remaining bindings are skipped, as in ch.py
                }
            }
        }
    }

    /// The host failed applying a firing: like ch.py's `_one`, the trigger's remaining bindings for
    /// this write are skipped.
    pub fn skip_trigger(&mut self) {
        if let Some(c) = self.cur.as_mut() { c.units.clear(); c.binds.clear(); }
    }

    pub fn fired_ok(&mut self, teid: &str) { *self.fired.entry(teid.to_string()).or_insert(0) += 1; }
    pub fn error(&mut self, teid: &str, msg: String) { self.errors.insert(teid.to_string(), msg); }
}

#[cfg(feature = "alloc-stats")]
impl Core {
    /// The memory breakdown (alloc-stats): the entities' properties in total and by class, and the sizes of the engine's side tables.
    pub fn mem_sizes(&self) -> Vec<crate::alloc_stats::Size> {
        use crate::alloc_stats::{jsize, Size};
        let mut v: Vec<Size> = vec![];
        let mut by: HashMap<String, (u64, u64)> = HashMap::new();
        let (mut n, mut bytes) = (0u64, 0u64);
        for e in self.docs.values() {
            let b: u64 = e.props.iter().map(|(k, x)| k.len() as u64 + 56 + jsize(x)).sum::<u64>() + e.cls.len() as u64 + 120;
            n += 1; bytes += b;
            let t = by.entry(e.cls.clone()).or_default(); t.0 += 1; t.1 += b;
        }
        v.push(("core.docs".into(), n, bytes));
        let mut top: Vec<_> = by.into_iter().collect();
        top.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
        for (c, (n, b)) in top.into_iter().take(6) { v.push((format!("core.docs[{c}]"), n, b)); }
        v.push(("core.unloaded".into(), self.unloaded.len() as u64, self.unloaded.iter().map(|(k, c)| (k.len() + c.len() + 64) as u64).sum()));
        v.push(("core.why".into(), self.why.len() as u64, self.why.iter().map(|((a, b), r)| (a.len() + b.len() + (match r { crate::expr::Reason::Text(t) | crate::expr::Reason::Ent(t) => t.len() }) + 96) as u64).sum()));
        v.push(("core.locals".into(), self.locals.len() as u64, self.locals.iter().map(|((a, b), m)| (a.len() + b.len() + 96) as u64 + m.iter().map(|(k, x)| k.len() as u64 + 56 + jsize(x)).sum::<u64>()).sum()));
        v.push(("core.ref_in".into(), self.ref_in.len() as u64, self.ref_in.iter().map(|(k, m)| k.len() as u64 + 64 + m.iter().map(|(h, _)| h.len() as u64 + 40).sum::<u64>()).sum()));
        v.push(("core.ref_of".into(), self.ref_of.len() as u64, self.ref_of.iter().map(|((a, b), l)| (a.len() + b.len() + 64) as u64 + l.iter().map(|s| s.len() as u64 + 24).sum::<u64>()).sum()));
        { let ix = self.ref_ix.borrow();
            v.push(("core.ref_ix(referencing)".into(), ix.len() as u64, ix.values().map(|m| m.iter().map(|(k, s)| k.len() as u64 + 64 + s.iter().map(|x| x.len() as u64 + 48).sum::<u64>()).sum::<u64>()).sum()));
        }
        v.push(("core.virt_live".into(), self.virt_live.len() as u64, self.virt_live.iter().map(|s| s.len() as u64 + 48).sum()));
        v.push(("core.expr_cache".into(), self.cache.borrow().len() as u64, 0));
        v
    }
}

/// The class an eid names: after a `namespace::`, up to the next colon (`membrane::Chat:main` is `Chat`).
pub fn class_of_eid(eid: &str) -> String {
    let tail = eid.rsplit_once("::").map_or(eid, |(_, r)| r);
    tail.split(':').next().unwrap_or("").to_string()
}

/// What a value is, for a refusal that names it.
fn describe(v: &V) -> &'static str {
    match v { V::None | V::Nil(_) => "null", V::Error(_) => "an error", V::Bool(_) => "a bool", V::Int(_) | V::Float(_) => "a number", V::Str(_) => "a text", V::List(_) => "a list", V::Dict(_) => "a dict", V::Ent(_) => "an entity", V::Ref(..) => "a reference" }
}
