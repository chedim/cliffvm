//! Eval accounting (#1143): how much work each getter and setter does, always on and cheap. Per (kind, class, property, pack) the table counts the
//! evaluations, their SELF time (the evaluation's own clock time, minus the time it waited in host calls, which is counted apart as `wait`, minus
//! the evaluations nested inside it, which count themselves) and their steps, and how many of them were SLOW (self time over the former allowance: measured, never a limit). Nothing here changes a value, writes a row or a journal line, or
//! reacts: the host reads the table on a tick and tells it to `Stats:eval` (`host.rs`, shipped pack `stats`).
//!
//! The table is a fixed `Vec` of `SLOTS` entries, open addressing on an FNV hash of the key: a key's strings are copied once, when its slot is first taken;
//! an evaluation of a known key allocates nothing. When `FULL` slots are taken, a new key is counted in the one `(other)` row (nothing is lost, nothing grows).
//! Each entry has a WINDOW count (what the host takes and clears every window) and a LIFETIME count (kept until `clear`).
//!
//! BUDGET (#1143): the boot fact `eval_budget_ms` (the owner's number, unset = off) names, at the end of each `Stats:eval` window, the getter keys whose self time in that
//! window passed it, on the entity `Stats:over` (`rows`, `budget_ms`, `window_s`, `at`; `rows` is `[]` when none): a hog is named, never stopped.
//!
//! ROUND BUDGET (#1143): the boot fact `round_budget_s` (the owner's, unset = off) starts a watcher; while a round runs longer, the innermost open getter or setter is what
//! `GET /global/busy` names (the door's own thread answers it, never the engine). The open evaluations are tracked only while the budget is set (`set_round_budget_s`).
//!
//! ACTIVITY (#1143, operator 2026-12-24: the graph shows REAL getter and setter activity): the same scopes also count, per WINDOW, the runs of each
//! (kind, ENTITY, property) in the second bounded table `ActTable`; the host tells it to the read-only entity `Activity:main` (class `Activity`,
//! RESIDENT, declared by the pack `activity`; everything on it is a getter's plain data, no verb):
//!   `rows`  [{kind: 'getter'|'setter', eid, prop, n, ms}]  the busiest keys, most runs first (`n` runs, `ms` self time as in `Stats:eval`), AT MOST `ACT_PUBLISH` (200: a PROPOSAL, not approved)
//!   `other` {n, ms}   the runs and the time of every key that is not in `rows`: the TRUE totals, whether it was cut by the table's bound or by `ACT_PUBLISH`
//!   `total_calls`, `total_ms`   everything the window counted: `sum(rows.n) + other.n == total_calls`, nothing is hidden, only collapsed
//!   `window_s`, `at`   the length of the window that ended and when
//! THE WINDOW is its own: `ACT_WINDOW_S` = 1 s (the operator's choice, 2026-12-24: pulses on a graph need a short window; `Stats:eval` keeps its 10 s).
//! Only a RUN counts: a getter read that hits its cache runs nothing and is not seen (a getter is seen when it is recomputed). The counts are the engine's
//! own: nothing is sampled and nothing is made up. THE CUTOFF: at most `ACT_FULL` keys are held at once (1024: a PROPOSAL, not approved). When the
//! table is full and a new key arrives, the LEAST ACTIVE half is folded into `other` (its true runs and time added there, the keys leave the table), so
//! the busiest keys stay with their true counts; a key that was folded and comes back starts a fresh row (its earlier runs stay in `other`, never lost).
//! IT PAUSES WHEN NOTHING CONSUMES IT. The consumer signal is the READ itself: a read of `Activity:main` marks it consumed now. The reads the host can
//! see are (1) a getter or a pack that reads one of its props (noted when the getter's evaluation records the read, `note_getter_read`, so a request that is gone before the tick still counts, and sampled from the getters that stand at the tick, `Fields::reads_props_of`; a read of its identity, `eid`, `cls` or `parents`, which a class check or a listing makes of every entity, is not a read of what it holds), (2) a peer subscribed to it
//! (`link_keys`), (3) `Host::get` / `Host::entity_props` of it (the door's and the entity route's outside reads). While the last read is within `ACT_HOLD_S`
//! (5 s: a PROPOSAL, not approved) the table counts and the host publishes every window; after it the counting STOPS (the hot path pays ONE flag test per run,
//! no insert, no hash) and nothing is published (the entity keeps its last values: `at` says how old they are); the next read resumes it, and the FIRST
//! window after a resume is empty or short (it counts from the resume). A library user with no host sets it with `set_activity_on`.
use crate::expr;
use serde_json::{json, Value as J};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub const KIND_GETTER: &str = "getter";
pub const KIND_SETTER: &str = "setter";
/// Slots in the table, and how many keys may take one (the rest share `(other)`): keys are (kind, class, property, pack): the shipped packs have a few hundred.
pub const SLOTS: usize = 2048;
pub const FULL: usize = 1024;
/// The class of the row that counts every key that did not fit.
pub const OTHER: &str = "(other)";

/// One key's counts as the host reads them. `ns` is self time without the waits, `wait_ns` the time in host calls (a `sql(...)`, a file read).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row { pub kind: String, pub cls: String, pub prop: String, pub pack: String, pub calls: u64, pub ns: u64, pub wait_ns: u64, pub steps: u64, pub slow: u64 }

#[derive(Clone, Copy, Default)]
struct Acc { calls: u64, ns: u64, wait_ns: u64, steps: u64, slow: u64 }
impl Acc {
    fn add(&mut self, ns: u64, wait_ns: u64, steps: u64) {
        self.calls += 1; self.ns = self.ns.saturating_add(ns); self.wait_ns = self.wait_ns.saturating_add(wait_ns); self.steps = self.steps.saturating_add(steps);
        // SLOW: this ONE evaluation's self time passed the former allowance (`expr::eval_time_ms`, default 10 ms). A flag for the reader, never a limit.
        if ns > expr::eval_time_ms().saturating_mul(1_000_000) { self.slow += 1; }
    }
}
struct Entry { kind: u8, cls: Box<str>, prop: Box<str>, pack: Box<str>, win: Acc, life: Acc }
impl Entry {
    fn row(&self, a: Acc) -> Row {
        Row { kind: (if self.kind == 0 { KIND_GETTER } else { KIND_SETTER }).into(), cls: self.cls.to_string(), prop: self.prop.to_string(), pack: self.pack.to_string(),
              calls: a.calls, ns: a.ns, wait_ns: a.wait_ns, steps: a.steps, slow: a.slow }
    }
}

pub struct Table { slots: Vec<Option<Entry>>, taken: usize, other: Entry, act: ActTable }
/// A key's place in the table: a slot, or the `(other)` row.
#[derive(Clone, Copy, Debug)]
pub struct Slot(usize);
const OTHER_SLOT: usize = usize::MAX;

fn kind_code(kind: &str) -> u8 { if kind == KIND_GETTER { 0 } else { 1 } }
fn hash(kind: u8, cls: &str, prop: &str, pack: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut eat = |b: u8| { h ^= b as u64; h = h.wrapping_mul(0x100000001b3); };
    eat(kind);
    for s in [cls, prop, pack] { for &b in s.as_bytes() { eat(b); } eat(0xff); }
    h
}

impl Default for Table { fn default() -> Table { Table::new() } }
impl Table {
    pub fn new() -> Table {
        Table { slots: (0..SLOTS).map(|_| None).collect(), taken: 0,
                other: Entry { kind: 0, cls: OTHER.into(), prop: "".into(), pack: "".into(), win: Acc::default(), life: Acc::default() }, act: ActTable::new() }
    }
    /// The slot of a key (taking one the first time). No allocation for a key already in.
    pub fn intern(&mut self, kind: &str, cls: &str, prop: &str, pack: &str) -> Slot {
        let k = kind_code(kind);
        let mut i = (hash(k, cls, prop, pack) as usize) % SLOTS;
        loop {
            match &self.slots[i] {
                Some(e) if e.kind == k && &*e.cls == cls && &*e.prop == prop && &*e.pack == pack => return Slot(i),
                Some(_) => i = (i + 1) % SLOTS,
                None => {
                    if self.taken >= FULL { return Slot(OTHER_SLOT); }
                    self.slots[i] = Some(Entry { kind: k, cls: cls.into(), prop: prop.into(), pack: pack.into(), win: Acc::default(), life: Acc::default() });
                    self.taken += 1;
                    return Slot(i);
                }
            }
        }
    }
    pub fn add(&mut self, s: Slot, ns: u64, wait_ns: u64, steps: u64) {
        let e = if s.0 == OTHER_SLOT { &mut self.other } else { match self.slots[s.0].as_mut() { Some(e) => e, None => return } };
        e.win.add(ns, wait_ns, steps);
        e.life.add(ns, wait_ns, steps);
    }
    pub fn record(&mut self, kind: &str, cls: &str, prop: &str, pack: &str, ns: u64, wait_ns: u64, steps: u64) {
        let s = self.intern(kind, cls, prop, pack);
        self.add(s, ns, wait_ns, steps);
    }
    /// What the window counted, cleared: the next window starts at zero. The lifetime keeps it.
    pub fn take_window(&mut self) -> Vec<Row> {
        let mut out = vec![];
        for e in self.slots.iter_mut().flatten().chain(std::iter::once(&mut self.other)) {
            if e.win.calls > 0 { out.push(e.row(e.win)); }
            e.win = Acc::default();
        }
        out
    }
    /// Everything counted since the start (or the last `clear`).
    pub fn lifetime(&self) -> Vec<Row> {
        self.slots.iter().flatten().chain(std::iter::once(&self.other)).filter(|e| e.life.calls > 0).map(|e| e.row(e.life)).collect()
    }
    /// Forget everything: the explicit reset.
    pub fn clear(&mut self) { *self = Table::new(); }
}

/// The top `n` rows by self time, as the list `Stats:eval.top` holds: {class, prop, pack, kind, calls, ms, wait_ms, steps, slow}.
pub fn rows_json(rows: &[Row], n: usize) -> J {
    let mut v: Vec<&Row> = rows.iter().collect();
    v.sort_by(|a, b| b.ns.cmp(&a.ns).then(b.calls.cmp(&a.calls)).then(a.cls.cmp(&b.cls)).then(a.prop.cmp(&b.prop)));
    let ms = |ns: u64| (ns as f64 / 1e6 * 1000.0).round() / 1000.0;
    J::Array(v.into_iter().take(n).map(|r| json!({"class": r.cls, "prop": r.prop, "pack": r.pack, "kind": r.kind, "calls": r.calls, "ms": ms(r.ns), "wait_ms": ms(r.wait_ns), "steps": r.steps, "slow": r.slow})).collect())
}

// ---- the activity table: per window, per (kind, ENTITY, property) --------------------------------------------------------------
/// Keys the activity table holds at once, and the bound of `Activity:main.rows`: a PROPOSAL, not approved (the Memo seat has ~1000 entities).
pub const ACT_FULL: usize = 1024;
const ACT_SLOTS: usize = 2 * ACT_FULL;
/// The rows `Activity:main.rows` publishes (the rest folds into `other`): a PROPOSAL, not approved.
pub const ACT_PUBLISH: usize = 200;
/// The activity window, in seconds: the operator's choice (2026-12-24), its own, shorter than `Stats:eval`'s.
pub const ACT_WINDOW_S: f64 = 1.0;
/// How long after the last read of `Activity:main` it goes on counting and publishing: a PROPOSAL, not approved.
pub const ACT_HOLD_S: f64 = 5.0;

/// One key's runs in the window: `calls` runs and `ns` of SELF time (as `Stats:eval` counts it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActRow { pub kind: String, pub eid: String, pub prop: String, pub calls: u64, pub ns: u64 }
/// What a window counted: the kept rows (most runs first), the true totals of the keys that were folded away, and everything counted.
/// `rows` runs plus `other_calls` is always `total_calls` (and the same for the time): nothing is hidden, only collapsed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActWindow { pub rows: Vec<ActRow>, pub other_calls: u64, pub other_ns: u64, pub total_calls: u64, pub total_ns: u64 }

impl ActWindow {
    /// Keep the `n` busiest rows; the rest go into `other` with their true runs and time (so rows + other is still the total).
    pub fn cut(&mut self, n: usize) {
        if self.rows.len() <= n { return; }
        for r in self.rows.drain(n..) { self.other_calls += r.calls; self.other_ns = self.other_ns.saturating_add(r.ns); }
    }
}

/// Whether anything is reading `Activity:main`: the time of the last read, and whether that is within the hold time.
#[derive(Debug, Clone, Copy, Default)]
pub struct Consumer { last: Option<f64> }
impl Consumer {
    pub fn read(&mut self, now: f64) { self.last = Some(now); }
    pub fn active(&self, now: f64) -> bool { self.last.map_or(false, |t| now - t <= ACT_HOLD_S) }
}

struct ActEntry { kind: u8, eid: Box<str>, prop: Box<str>, calls: u64, ns: u64 }
pub struct ActTable { slots: Vec<Option<ActEntry>>, taken: usize, other_calls: u64, other_ns: u64, total_calls: u64, total_ns: u64 }

fn act_hash(kind: u8, eid: &str, prop: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut eat = |b: u8| { h ^= b as u64; h = h.wrapping_mul(0x100000001b3); };
    eat(kind);
    for s in [eid, prop] { for &b in s.as_bytes() { eat(b); } eat(0xff); }
    h
}

impl Default for ActTable { fn default() -> ActTable { ActTable::new() } }
impl ActTable {
    pub fn new() -> ActTable { ActTable { slots: (0..ACT_SLOTS).map(|_| None).collect(), taken: 0, other_calls: 0, other_ns: 0, total_calls: 0, total_ns: 0 } }
    /// The slot a key is in, or the empty one it would take. Never allocates.
    fn probe(&self, k: u8, eid: &str, prop: &str) -> usize {
        let mut i = (act_hash(k, eid, prop) as usize) % ACT_SLOTS;
        loop {
            match &self.slots[i] {
                Some(e) if e.kind == k && &*e.eid == eid && &*e.prop == prop => return i,
                Some(_) => i = (i + 1) % ACT_SLOTS,
                None => return i,
            }
        }
    }
    /// One run of (kind, eid, prop) that took `ns` of self time. A key already in allocates nothing. A new key into a full table first folds the
    /// least active half into `other` (their true runs and time), so the busiest keys stay with their true counts.
    pub fn record(&mut self, kind: &str, eid: &str, prop: &str, ns: u64) {
        self.total_calls += 1; self.total_ns = self.total_ns.saturating_add(ns);
        let k = kind_code(kind);
        let mut i = self.probe(k, eid, prop);
        if self.slots[i].is_none() {
            if self.taken >= ACT_FULL { self.fold_least_active(); i = self.probe(k, eid, prop); }
            self.slots[i] = Some(ActEntry { kind: k, eid: eid.into(), prop: prop.into(), calls: 0, ns: 0 });
            self.taken += 1;
        }
        if let Some(e) = self.slots[i].as_mut() { e.calls += 1; e.ns = e.ns.saturating_add(ns); }
    }
    /// Keep the busiest half (most runs, then most time, then the key), fold the rest into `other`, and lay the kept ones out again.
    fn fold_least_active(&mut self) {
        let mut all: Vec<ActEntry> = self.slots.iter_mut().filter_map(|s| s.take()).collect();
        all.sort_by(|a, b| b.calls.cmp(&a.calls).then(b.ns.cmp(&a.ns)).then(a.eid.cmp(&b.eid)).then(a.prop.cmp(&b.prop)));
        let keep = ACT_FULL / 2;
        for e in all.drain(keep.min(all.len())..) { self.other_calls += e.calls; self.other_ns = self.other_ns.saturating_add(e.ns); }
        self.taken = all.len();
        for e in all { let i = self.probe(e.kind, &e.eid, &e.prop); self.slots[i] = Some(e); }
    }
    /// What the window counted, most runs first, cleared: the next window starts at zero.
    pub fn take_window(&mut self) -> ActWindow {
        let mut rows: Vec<ActRow> = self.slots.iter_mut().filter_map(|s| s.take())
            .map(|e| ActRow { kind: (if e.kind == 0 { KIND_GETTER } else { KIND_SETTER }).into(), eid: e.eid.to_string(), prop: e.prop.to_string(), calls: e.calls, ns: e.ns }).collect();
        rows.sort_by(|a, b| b.calls.cmp(&a.calls).then(b.ns.cmp(&a.ns)).then(a.eid.cmp(&b.eid)).then(a.prop.cmp(&b.prop)));
        let w = ActWindow { rows, other_calls: self.other_calls, other_ns: self.other_ns, total_calls: self.total_calls, total_ns: self.total_ns };
        self.taken = 0; self.other_calls = 0; self.other_ns = 0; self.total_calls = 0; self.total_ns = 0;
        w
    }
}

/// `Activity:main.rows`: {kind, eid, prop, n, ms}.
pub fn act_rows_json(rows: &[ActRow]) -> J {
    let ms = |ns: u64| (ns as f64 / 1e6 * 1000.0).round() / 1000.0;
    J::Array(rows.iter().map(|r| json!({"kind": r.kind, "eid": r.eid, "prop": r.prop, "n": r.calls, "ms": ms(r.ns)})).collect())
}

// ---- the process's one table, and the guard the field's evaluations take --------------------------------------------------------
static ON: AtomicBool = AtomicBool::new(false);
static ACT_ON: AtomicBool = AtomicBool::new(false);
/// Count the activity table (or stop): the host turns it on while something reads `Activity:main`; a library user sets it. Off, a run pays one flag test.
pub fn set_activity_on(on: bool) { ACT_ON.store(on, Ordering::Relaxed); }
pub fn is_activity_on() -> bool { ACT_ON.load(Ordering::Relaxed) }
static GLOBAL: OnceLock<Mutex<Table>> = OnceLock::new();
fn table() -> std::sync::MutexGuard<'static, Table> { GLOBAL.get_or_init(|| Mutex::new(Table::new())).lock().unwrap_or_else(|e| e.into_inner()) }
/// Count (or stop counting). Off by default for a library user; the host turns it on unless the boot fact `eval_stats` is false.
pub fn set_on(on: bool) { ON.store(on, Ordering::Relaxed); }
pub fn is_on() -> bool { ON.load(Ordering::Relaxed) }
pub fn global_lifetime() -> Vec<Row> { table().lifetime() }
pub fn global_take_window() -> Vec<Row> { table().take_window() }
pub fn global_clear() { table().clear(); }
/// What the activity table counted since the last take, cleared (the host's window).
pub fn global_activity_take() -> ActWindow { table().act.take_window() }

thread_local! {
    /// the steps every evaluation on this thread has taken (`expr::eval` adds its own when it ends)
    static STEPS: Cell<u64> = const { Cell::new(0) };
    /// what the scopes nested in the current one took in all: (clock ns, waited ns, steps), so the outer one counts only its own
    static CHILD: Cell<(u64, u64, u64)> = const { Cell::new((0, 0, 0)) };
}
/// `expr::eval` tells the steps one evaluation took.
pub fn add_steps(n: u64) { STEPS.with(|s| s.set(s.get().wrapping_add(n))); }

/// The guard of one getter or setter run: counts it when dropped.
pub struct Scope<'a> { slot: Slot, t0: u64, w0: u64, s0: u64, saved: (u64, u64, u64), kind: &'static str, eid: &'a str, prop: &'a str }
/// `eid` and `prop` name the entity and the property the run is for: the activity table counts them (the stats table counts class and property).
pub fn scope<'a>(kind: &'static str, cls: &str, prop: &'a str, pack: &str, eid: &'a str) -> Option<Scope<'a>> {
    if !is_on() { return None; }
    if ROUND_BUDGET.load(Ordering::Relaxed) != 0 { round_state().stack.push(format!("{kind} {cls}.{prop} {eid}")); }
    let slot = table().intern(kind, cls, prop, pack);
    let saved = CHILD.with(|c| c.replace((0, 0, 0)));
    Some(Scope { slot, t0: expr::clock_ns(), w0: expr::waited_ns(), s0: STEPS.with(|s| s.get()), saved, kind, eid, prop })
}
impl Drop for Scope<'_> {
    fn drop(&mut self) {
        if ROUND_BUDGET.load(Ordering::Relaxed) != 0 { round_state().stack.pop(); }
        let tot = (expr::clock_ns().saturating_sub(self.t0), expr::waited_ns().saturating_sub(self.w0), STEPS.with(|s| s.get()).wrapping_sub(self.s0));
        let kids = CHILD.with(|c| c.get());
        let own = (tot.0.saturating_sub(kids.0), tot.1.saturating_sub(kids.1), tot.2.saturating_sub(kids.2));
        CHILD.with(|c| c.set((self.saved.0 + tot.0, self.saved.1 + tot.1, self.saved.2 + tot.2)));
        let self_ns = own.0.saturating_sub(own.1);
        let mut t = table();   // ONE lock for both tables
        t.add(self.slot, self_ns, own.1, own.2);
        if is_activity_on() { t.act.record(self.kind, self.eid, self.prop, self_ns); }
    }
}

// ---- the round budget: what is running when a round is long ------------------------------------------------------------------
/// The owner's round budget in nanoseconds (0 = off: nothing below is touched).
static ROUND_BUDGET: AtomicU64 = AtomicU64::new(0);
#[derive(Default)]
struct RoundState { since: Option<std::time::Instant>, stack: Vec<String>, hung: Option<String>, last: Option<(String, f64)> }
fn round_state() -> std::sync::MutexGuard<'static, RoundState> {
    static S: OnceLock<Mutex<RoundState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(RoundState::default())).lock().unwrap_or_else(|e| e.into_inner())
}
/// The owner's round budget (`round_budget_s`): from now on the open evaluations are tracked and a watcher thread keeps what is open when a round passes it.
pub fn set_round_budget_s(s: f64) {
    ROUND_BUDGET.store((s * 1e9) as u64, Ordering::Relaxed);
    static WATCHER: std::sync::Once = std::sync::Once::new();
    WATCHER.call_once(|| { let _ = std::thread::Builder::new().name("cliffvm-round-watch".into()).spawn(|| loop {
        let b = ROUND_BUDGET.load(Ordering::Relaxed).max(1_000_000);
        std::thread::sleep(std::time::Duration::from_nanos(b / 4));
        let mut r = round_state();
        if let Some(t) = r.since { if t.elapsed().as_nanos() as u64 > ROUND_BUDGET.load(Ordering::Relaxed) { r.hung = r.stack.last().cloned().or(Some("(between evaluations)".into())); } }
    }); });
}
/// A round: while the guard lives the door's `/global/busy` says one is running.
pub struct Round(bool);
pub fn round() -> Round {
    if ROUND_BUDGET.load(Ordering::Relaxed) == 0 { return Round(false); }
    let mut r = round_state();
    if r.since.is_some() { return Round(false); }   // a round inside a round is the outer one
    r.since = Some(std::time::Instant::now()); r.stack.clear(); r.hung = None;
    Round(true)
}
impl Drop for Round {
    fn drop(&mut self) {
        if !self.0 { return; }
        let mut r = round_state();
        if let (Some(t), Some(k)) = (r.since.take(), r.hung.take()) {
            let s = t.elapsed().as_secs_f64();
            if r.last.as_ref().map_or(true, |(_, l)| s >= *l) { r.last = Some((k, s)); }
        }
        r.stack.clear();
    }
}
/// What `GET /global/busy` answers, or None when no budget is set (the route is not the door's).
pub fn busy_status() -> Option<J> {
    let b = ROUND_BUDGET.load(Ordering::Relaxed);
    if b == 0 { return None; }
    let r = round_state();
    let last = r.last.as_ref().map_or(J::Null, |(k, s)| json!({"key": k, "round_s": s}));
    Some(match r.since {
        Some(t) => json!({"running": true, "round_s": t.elapsed().as_secs_f64(), "key": r.stack.last(), "budget_s": b as f64 / 1e9, "last": last}),
        None => json!({"running": false, "round_s": 0.0, "key": J::Null, "budget_s": b as f64 / 1e9, "last": last}),
    })
}

// ---- the host: `Stats:eval` ----------------------------------------------------------------------------------------------
/// The window the host publishes at, in seconds (the boot fact `eval_stats_window_s`; a threshold, FLAGGED for the operator).
#[cfg(feature = "store")]
pub const DEFAULT_WINDOW_S: f64 = 10.0;
/// The entity the accounting is told to, and the writer of its writes (an outside-style stamp, never journalled: like an unload, not part of a replay).
#[cfg(feature = "store")]
pub const ENTITY: &str = "Stats:eval";
/// The entity the activity window is told to (the class `Activity`, declared by the pack `activity`; written like `Stats:eval`).
#[cfg(feature = "store")]
pub const ACTIVITY: &str = "Activity:main";
#[cfg(feature = "store")]
/// The props `Activity:main` holds (what it publishes): a getter that reads one of these is a reader of it. Its identity (`eid`, `cls`, `parents`) is not: a class check or a listing reads that of every entity.
pub const ACT_PROPS: [&str; 6] = ["window_s", "rows", "other", "total_calls", "total_ms", "at"];
/// A getter's evaluation read `prop` of `eid`: if that is a data prop of `Activity:main`, that is a read of it NOW (one length compare for any other entity). A request that reads the rows
/// while it is answered is gone before the host's next tick, so the signal is taken here, not only sampled from the getters that stand at the tick.
#[cfg(feature = "store")]
#[inline]
pub(crate) fn note_getter_read(eid: &str, prop: &str) {
    if eid.len() == ACTIVITY.len() && eid == ACTIVITY && ACT_PROPS.contains(&prop) { ACT_READ.store(true, Ordering::Relaxed); }
}
/// (the browser build has no host and no `Activity:main`: nothing to note)
#[cfg(not(feature = "store"))]
#[inline]
pub(crate) fn note_getter_read(_eid: &str, _prop: &str) {}
/// (when this window began, who reads it): the activity window's own state.
#[cfg(feature = "store")]
static ACT_STATE: Mutex<Option<(f64, Consumer)>> = Mutex::new(None);
/// Set by `Host::get` / `Host::entity_props` of `Activity:main`: an outside read; the tick turns it into the time of the last read.
#[cfg(feature = "store")]
pub(crate) static ACT_READ: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "store")]
const WRITER: &str = "host:stats";
#[cfg(feature = "store")]
static STATE: Mutex<Option<(f64, f64)>> = Mutex::new(None);   // (window_s, when the window began)
#[cfg(feature = "store")]
const TOP: usize = 20;
/// The owner's getter budget in ms (`eval_budget_ms`, f64 bits; the sign bit set = unset, nothing is named).
#[cfg(feature = "store")]
static BUDGET: AtomicU64 = AtomicU64::new(1 << 63);
#[cfg(feature = "store")]
const OVER: &str = "Stats:over";

#[cfg(feature = "store")]
impl crate::host::Host {
    /// Count evaluations and publish them on `Stats:eval` every `window_s` seconds (the boot fact `eval_stats`, default on, turns it off by never calling this).
    /// The pack `stats` must be loaded (it declares the class RESIDENT). The entity is born here, not journalled.
    pub fn enable_stats(&self, window_s: f64) {
        set_on(true);
        let now = self.now();
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((window_s, now));
        let props = json!({"window_s": 0.0, "top": [], "total_calls": 0, "total_ms": 0.0, "top_total": [], "life_calls": 0, "life_ms": 0.0, "reset": false, "at": now});
        self.inject_born(now, ENTITY, "Stats", props.as_object().cloned().unwrap_or_default(), WRITER, WRITER, None);
    }

    /// The owner's getter budget (the boot fact `eval_budget_ms`, unset = never called): from now on each window names, on `Stats:over`, the getter keys whose self time in it passed `ms`.
    /// After `enable_stats` (the window is its window); the entity is born here, empty.
    pub fn set_eval_budget_ms(&self, ms: f64) {
        BUDGET.store(ms.to_bits(), Ordering::Relaxed);
        let now = self.now();
        let props = json!({"rows": [], "budget_ms": ms, "window_s": 0.0, "at": now});
        self.inject_born(now, OVER, "Stats", props.as_object().cloned().unwrap_or_default(), WRITER, WRITER, None);
    }

    /// Tell the per-entity activity window to `Activity:main` every window (the same window as `Stats:eval`: `enable_stats` first). The pack `activity` must be loaded.
    pub fn enable_activity(&self) {
        let now = self.now();
        *ACT_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, Consumer::default()));
        ACT_READ.store(false, Ordering::Relaxed);   // a fresh start is unread: a read noted before it is not this entity's
        let props = json!({"window_s": 0.0, "rows": [], "other": {"n": 0, "ms": 0.0}, "total_calls": 0, "total_ms": 0.0, "at": now});
        self.inject_born(now, ACTIVITY, "Activity", props.as_object().cloned().unwrap_or_default(), WRITER, WRITER, None);
    }

    /// On the host's tick: the activity window. A read of `Activity:main` (a getter that reads it, a peer subscribed to it, an outside `get`) marks it consumed;
    /// while it is, the table counts and each window (`ACT_WINDOW_S`) is published; past the hold time counting stops and nothing is published.
    pub(crate) fn activity_tick(&self) {
        let mut st = ACT_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some((since, cons)) = st.as_mut() else { return };
        let now = self.now();
        let read_by_engine = { let g = self.engine().lock().unwrap_or_else(|e| e.into_inner()); g.1.reads_props_of(ACTIVITY, &ACT_PROPS) || g.1.link_keys().iter().any(|(e, _)| e == ACTIVITY) };
        if ACT_READ.swap(false, Ordering::Relaxed) || read_by_engine { cons.read(now); }
        if !cons.active(now) {
            if is_activity_on() { set_activity_on(false); let _ = global_activity_take(); }   // paused: what was counted is dropped, the resume starts clean
            *since = now;
            return;
        }
        if !is_activity_on() { set_activity_on(true); *since = now; return; }   // resumed: the first window counts from here
        if now - *since < ACT_WINDOW_S { return; }
        let mut aw = global_activity_take();
        aw.cut(ACT_PUBLISH);
        let ms = |ns: u64| (ns as f64 / 1e6 * 1000.0).round() / 1000.0;
        let puta = |p: &str, v: J| self.inject_write(now, ACTIVITY, p, v, WRITER, WRITER);
        puta("window_s", json!(now - *since));
        puta("rows", act_rows_json(&aw.rows));
        puta("other", json!({"n": aw.other_calls, "ms": ms(aw.other_ns)}));
        puta("total_calls", json!(aw.total_calls));
        puta("total_ms", json!(ms(aw.total_ns)));
        puta("at", json!(now));
        *since = now;
    }

    /// On the host's tick: a reset asked for (`Stats:eval.reset = true`) clears the table and the flag; a window that is over is published and starts again.
    pub(crate) fn stats_tick(&self) {
        let Some((window_s, since)) = *STATE.lock().unwrap_or_else(|e| e.into_inner()) else { return };
        let now = self.now();
        let reset = self.get(ENTITY, "reset") == json!(true);
        if !reset && now - since < window_s { return; }
        if reset { global_clear(); }
        let win = global_take_window();
        let life = global_lifetime();
        let ms = |ns: u64| (ns as f64 / 1e6 * 1000.0).round() / 1000.0;
        let sum = |v: &[Row], f: fn(&Row) -> u64| v.iter().map(f).sum::<u64>();
        let put = |p: &str, v: J| self.inject_write(now, ENTITY, p, v, WRITER, WRITER);
        put("window_s", json!(now - since));
        put("top", rows_json(&win, TOP));
        put("total_calls", json!(sum(&win, |r| r.calls)));
        put("total_ms", json!(ms(sum(&win, |r| r.ns))));
        put("top_total", rows_json(&life, TOP));
        put("life_calls", json!(sum(&life, |r| r.calls)));
        put("life_ms", json!(ms(sum(&life, |r| r.ns))));
        put("at", json!(now));
        let budget = f64::from_bits(BUDGET.load(Ordering::Relaxed));
        if budget >= 0.0 {
            let over: Vec<Row> = win.iter().filter(|r| r.kind == KIND_GETTER && r.ns as f64 / 1e6 > budget).cloned().collect();
            let puto = |p: &str, v: J| self.inject_write(now, OVER, p, v, WRITER, WRITER);
            puto("rows", J::Array(rows_json(&over, over.len()).as_array().cloned().unwrap_or_default().into_iter().map(|mut r| { if let Some(o) = r.as_object_mut() { o.remove("wait_ms"); o.remove("steps"); o.remove("slow"); } r }).collect()));
            puto("window_s", json!(now - since));
            puto("at", json!(now));
        }
        if reset { put("reset", json!(false)); }
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((window_s, now));
    }
}
