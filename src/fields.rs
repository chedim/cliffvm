//! #994 row 2: goalgraph's 12 triggers (+ the wait tick) as FIELDS, native VM only (doc section 5).
//! A field is a getter (a value that is a pure function of the field) or an on-setter (WHEN the
//! prop is written and a condition holds, write other props). Counting is a computed getter
//! (`open_blockers`), not decrement-on-event: idempotent and replay-safe. The getter's value is
//! held on the entity in memory (never stored: operator 2026-11-24, a row holds what was written and a restore computes the getters again).
//! OFF by default: nothing in lib.rs or the seat wires this in; the parity gate builds it.
use std::collections::VecDeque;

use serde_json::{json, Value as J};

use crate::vm::{Core, Host, Write};

const BLOCKER_CLASSES: [&str; 3] = ["Task", "Decision", "Wait"];

/// finished(b): Task/Wait -> status 'done'; Decision -> answered: decided, in_flight, closed or dropped (#1139; doc section 5).
const OPEN_BLOCKERS_FILTER: &str = "t.eid in (b.blocks or []) and not ((b.cls == 'Decision' and b.status in ['decided', 'in_flight', 'closed', 'dropped']) or (b.cls != 'Decision' and b.status == 'done'))";

/// `this` is the entity written (`x` is the old name, still bound for migrated scripts); `clock` the time.
/// Each write: (target entity expr, prop, value expr). The first branch is `WHEN when: writes`; `els` are the
/// `ELSE WHEN` branches in order, a plain `ELSE` being the condition `True`. The first true branch runs, only it.
/// Written in cliffhanger's text form (`syntax.rs`, packs/goalgraph.c1f).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OnSet {
    pub name: String,
    pub cls: String,
    pub prop: String,
    pub when: String,
    pub writes: Vec<(String, String, String)>,
    pub els: Vec<(String, Vec<(String, String, String)>)>,
    /// the pack it came from ("" for one built outside a pack: no class checks)
    pub pack: String,
    /// the setter of the same class, property and name in the layer BELOW, which a line `super` runs (its own `below` is the next one down)
    pub below: Option<Box<OnSet>>,
    /// `on-write`: it runs for writes, not for the getter's own values, and the getter is computed again after it
    pub on_write: bool,
    /// `on-append`: it runs for `+=` only and `this.<prop>` is what is added; the getter is computed again after it
    pub on_append: bool,
    /// `on-load`: an `on-setter` that also runs for the first value its getter takes after the entity is loaded (a restart, a return from eviction), when its WHEN holds; the plain ones stay quiet there
    pub on_load: bool,
    /// `Class.prop[name] on-write`: the name the handler calls the written key ("" for a setter of the whole property)
    pub key: String,
    /// the contiguous `--` comment lines directly above the header, joined by newlines; "" when none (#1143)
    pub doc: String,
    /// the schedule line the definition ends with (`syntax::Sched`), if any: the engine runs the setter once at its armed second
    pub sched: Option<crate::syntax::Sched>,
}

/// The names a setter's expressions use for the entity written: `this`, and `x` for scripts written before the rename.
/// One arm of a getter: its pack, its WHEN, its expression, the rank of its class on the entity (0 = nearest) and the property it gives.
#[derive(Clone)]
struct Arm { pack: String, when: Option<String>, expr: String, rank: usize, prop: String }

/// The names read as `super.<name>` in an expression text (each once, in order of first use). `super` must stand alone (not the tail of a longer word).
fn super_names(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let (mut v, mut i) = (vec![], 0);
    while let Some(k) = text[i..].find("super.") {
        let at = i + k;
        let alone = at == 0 || !(b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_' || b[at - 1] == b'.');
        let st = at + 6;
        let en = st + text[st..].bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
        if alone && en > st { let n = text[st..en].to_string(); if !v.contains(&n) { v.push(n); } }
        i = en.max(at + 1);
    }
    v
}
fn has_super(text: &str) -> bool { !super_names(text).is_empty() }
/// `super.<name>` replaced by `local` (only where `super` stands alone and the name ends there).
fn replace_super(text: &str, name: &str, local: &str) -> String {
    let pat = format!("super.{name}");
    let b = text.as_bytes();
    let (mut out, mut i) = (String::new(), 0);
    while let Some(k) = text[i..].find(&pat) {
        let at = i + k; let end = at + pat.len();
        let alone = at == 0 || !(b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_' || b[at - 1] == b'.');
        let ends = end >= b.len() || !(b[end].is_ascii_alphanumeric() || b[end] == b'_');
        out.push_str(&text[i..at]);
        if alone && ends { out.push_str(local); } else { out.push_str(&pat); }
        i = end;
    }
    out.push_str(&text[i..]);
    out
}

fn me(eid: &str) -> [(&'static str, &str); 2] { [("this", eid), ("x", eid)] }
fn is_me(target: &str) -> bool { target == "this" || target == "x" }

/// The names a write sees: `this` and the loop names bound to entities; `clock` and the loop names bound to values.
fn scope<'a>(eid: &'a str, binds: &'a [(String, crate::vm::Item)], now: f64) -> (Vec<(&'a str, &'a str)>, Vec<(&'a str, J)>) {
    let mut vars: Vec<(&str, &str)> = me(eid).to_vec();
    let mut extra: Vec<(&str, J)> = vec![("clock", json!(now))];
    for (k, it) in binds {
        match it { crate::vm::Item::Ent(e) => vars.push((k.as_str(), e.as_str())), crate::vm::Item::Val(v) => extra.push((k.as_str(), v.clone())) }
    }
    (vars, extra)
}


pub const LLM_CALL: &str = "membrane::llm.call";
/// the class a pack OWNS to handle the model calls: the host births one `LlmCall:<n>` entity per queued call (host.rs `pump`), the pack calls the model and writes the receipt
pub const LLM_CLASS: &str = "LlmCall";

/// The entities a getter of `cls` applies to: that class, or an entity with it among its ISA parents.
fn of_kind(core: &Core, cls: &str) -> Vec<String> {
    core.docs.iter().filter(|(k, e)| cls == ROOT_CLASS || e.in_classes(cls) || has_kind(core, k, &e.props, cls)).map(|(k, _)| k.clone()).collect()
}

/// The implicit root class: every entity's chain of classes ends in it (docs/c1f-layers.md, "One rule").
pub const ROOT_CLASS: &str = "Entity";

/// How near a getter's class `gcls` is to an entity: its place in the class list (`parents`, nearest first; the eid class when there is none),
/// FAR a kind found up the ISA chain, ROOT the root `Entity`; None when the class does not apply. The nearest class's arms are tried first.
const FAR: usize = 1_000_000;
const ROOT: usize = usize::MAX;
fn class_rank(core: &Core, eid: &str, e: &crate::vm::Ent, gcls: &str) -> Option<usize> {
    class_rank_in(core, eid, e, &e.class_names(), gcls)
}
fn class_rank_in(core: &Core, eid: &str, e: &crate::vm::Ent, names: &[String], gcls: &str) -> Option<usize> {
    if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(gcls)) { return Some(i); }
    if gcls == ROOT_CLASS { return Some(ROOT); }
    if has_kind(core, eid, &e.props, gcls) { return Some(FAR); }
    None
}

/// `x is <cls>` (#1143): the class list (`parents`, nearest first), an ancestor up the ISA chain, or the root `Entity`; false for an entity that is not loaded.
pub(crate) fn entity_is(core: &Core, eid: &str, cls: &str) -> bool {
    if let Some(k) = crate::expr::reason_class(eid).filter(|_| !core.docs.contains_key(eid)) { return cls == ROOT_CLASS || k == cls; }   // an engine reason (a synthetic entity: no row, one class)
    core.docs.get(eid).map_or(false, |e| cls == ROOT_CLASS || e.in_classes(cls) || has_kind(core, eid, &e.props, cls))
}

/// A kind among an entity's ISA parents: named by the parent's id (`cls:chatthing` is ChatThing, mirrored or not),
/// or found up the chain (core.is_a).
fn has_kind(core: &Core, eid: &str, props: &serde_json::Map<String, J>, cls: &str) -> bool {
    let Some(ps) = props.get("parents").filter(|p| !p.is_null()) else { return false };
    let named = |p: &J| p.as_str().map(|s| s.rsplit(':').next().unwrap_or("").eq_ignore_ascii_case(cls)).unwrap_or(false);
    let direct = match ps { J::Array(a) => a.iter().any(named), p => named(p) };
    direct || core.is_a(&NoHost, eid, cls)
}

/// No lookups: what ISA needs is on the entities (getters_of runs where no host is at hand).
struct NoHost;
impl Host for NoHost {
    fn resolve(&self, _: &str) -> Option<String> { None }
    fn resolve_exact(&self, _: &str) -> Option<String> { None }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}

/// writer prefix of an own-name store (rule 6): it fires getters but not setters
/// The classes of an entity, or, when it is not there yet (a write is about to make it), the class its id names.
fn classes_of(core: &Core, eid: &str) -> Vec<String> {
    core.docs.get(eid).map(|d| d.class_names()).unwrap_or_else(|| vec![crate::vm::class_of_eid(eid).to_string()])
}

const DIRECT: &str = "field:direct:";

pub fn on_setters() -> Vec<OnSet> { crate::translate::goalgraph_setters() }

/// A getter declared in cliffhanger (`<Class>.<field> getter: <expr>`, #994 rule 2): the field's value is the
/// expression, recalculated when something it read changes. `this` is the entity; `clock` the time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Getter {
    pub cls: String, pub prop: String, pub expr: String,
    /// how many written arms were folded into `expr` (informational)
    pub arms: usize,
    /// the arms as written, in order: (WHEN or None for the default, expression). Only a parsed pack carries them, for `compose` to stack
    /// the arms of several layers; the composed getter has none.
    pub parts: Vec<(Option<String>, String)>,
    /// the pack that supplied the getter (set by `compose`)
    pub pack: String,
    /// a getter defined by SEVERAL layers: every arm of every layer, the top layer's first, as (pack, WHEN or None, expression). The first
    /// arm whose WHEN holds is evaluated, so the layer that supplied the value is known (`Why`); `expr` is the same list folded into one
    /// expression (for the levels and the type inference).
    pub layers: Vec<(String, Option<String>, String)>,
    /// `X.f lazy getter:`: computed where it is read, never stored, cached or computed in a round (the engine's `lazy_value`)
    pub lazy: bool,
    /// `X.f lazy cached getter:`: the value is kept with the cells it read and dropped when one changes (`vm::LazyCache`)
    pub cached: bool,
    /// the contiguous `--` comment lines directly above the definition (the first arm that has one), joined by newlines; "" when none (#1143)
    pub doc: String,
    /// the schedule line the definition ends with (`syntax::Sched`), if any: the engine evaluates the getter again at its armed second
    pub sched: Option<crate::syntax::Sched>,
    /// set on the PLANNER the engine adds for a scheduled definition (`Plan`): this getter is the definition's armed second, not a getter a pack wrote
    pub plan: Option<Plan>,
}

/// What a planner getter arms (docs/time.md, the schedule line): the definition (a getter's property or a setter's name), whether it is a setter, and the grid of an `every`.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan { pub of: String, pub setter: bool, pub every: Option<f64>, pub cron: Option<String> }

/// The planner's property of a scheduled definition (`k`: the getter's property, or the setter's name), the property a fire is written to, and the text of the reason a missed one-shot carries.
pub fn armed_prop(k: &str) -> String { format!("armed_{}", k.replace('-', "_")) }
const FIRED: &str = "fired_";
const ARMED: &str = "armed_";
/// The writer of a fire (an outside write: journalled, so a replay re-derives what it did).
pub const SCHEDULE_WRITER: &str = "schedule";
const MISSED: &str = "its time passed while the seat was down";
fn at_key(at: f64) -> u64 { if at > 0.0 { at.to_bits() } else { 0 } }
/// A ring among the scheduled definitions of some packs: each is anchored on what the next one gives or writes (`a` after `time(ref(this.b))`, `b` after `time(ref(this.a))`), or on itself. The ring as `A -> B -> A`.
/// Conservative by name: a definition gives its property (a getter) or the properties its setter writes to `this`; an anchor reads one when it names it (on the same class, or with the class written as an entity literal).
fn schedule_ring<'a>(packs: impl Iterator<Item = &'a crate::syntax::Pack>) -> Option<String> {
    type Def = (String, String, String, Vec<String>);   // (label, class, anchor, what it gives)
    let mut defs: Vec<Def> = vec![];
    for p in packs {
        for g in &p.getters { if let Some(crate::syntax::Sched::After { anchor, .. }) = &g.sched { defs.push((format!("{}.{}", g.cls, g.prop), g.cls.clone(), anchor.clone(), vec![g.prop.clone()])); } }
        for st in &p.setters {
            if let Some(crate::syntax::Sched::After { anchor, .. }) = &st.sched {
                let gives = std::iter::once(&st.writes).chain(st.els.iter().map(|(_, w)| w)).flatten().filter(|(t, _, _)| t == "this").map(|(_, pr, _)| crate::syntax::written(pr).to_string()).collect();
                defs.push((format!("{}.{}", st.cls, st.name), st.cls.clone(), anchor.clone(), gives));
            }
        }
    }
    // an edge a -> b: b's anchor reads what a gives, so a's run moves b's second
    let edge = |a: usize, b: usize| defs[a].3.iter().any(|o| reads_name(&defs[b].2, o) && (defs[a].1 == defs[b].1 || defs[b].2.contains(&format!("{}:", defs[a].1))));
    fn walk(n: usize, edge: &dyn Fn(usize, usize) -> bool, start: usize, path: &mut Vec<usize>, seen: &mut Vec<usize>) -> bool {
        let last = *path.last().unwrap();
        for next in 0..n {
            if !edge(last, next) { continue; }
            if next == start { return true; }
            if seen.contains(&next) { continue; }
            seen.push(next); path.push(next);
            if walk(n, edge, start, path, seen) { return true; }
            path.pop();
        }
        false
    }
    for start in 0..defs.len() {
        let mut path = vec![start];
        if walk(defs.len(), &edge, start, &mut path, &mut vec![start]) {
            let mut names: Vec<&str> = path.iter().map(|&i| defs[i].0.as_str()).collect();
            names.push(defs[start].0.as_str());
            return Some(names.join(" -> "));
        }
    }
    None
}

/// The planner getters of a set of definitions: `(cls, getter prop or setter name, setter?, schedule)`.
fn planners(defs: Vec<(String, String, bool, crate::syntax::Sched)>) -> Vec<Getter> {
    defs.into_iter().map(|(cls, k, setter, sc)| {
        let (expr, every, cron) = match &sc {
            crate::syntax::Sched::After { secs, anchor } => (format!("({anchor}) + {}", if secs.fract() == 0.0 { format!("{}", *secs as i64) } else { secs.to_string() }), None, None),
            crate::syntax::Sched::Every { secs } => (format!("'every {secs}s'"), Some(*secs), None),
            crate::syntax::Sched::Cron { text } => (format!("'every {text}'"), None, Some(text.clone())),
        };
        Getter { cls, prop: armed_prop(&k), expr, arms: 1, plan: Some(Plan { of: k, setter, every, cron }), ..Default::default() }
    }).collect()
}

/// The input key of a getter that reads `clock`.
const CLOCK: &str = "\u{0}clock";

/// Getter levels: a getter that reads another getter's field sits above it, so a round computes lower levels first. A cycle
/// keeps the level it reached (its closing edge reads the previous value, rule 8).
///
/// Which getters a read lands on is class-aware (the same expression types `infer.rs` uses): `this.n` reads `n` of THIS getter's
/// class; `x.n` / `g.n` / `${x}['n']` read `n` of x's class when it is known (`this`, a loop variable over `instances('X')`
/// or over a getter of known element type, a constructor, an entity literal). Where the class is unknown the read is
/// conservative (every getter of that name), but such an edge is dropped when it would close a cycle that the known edges do
/// not: a name collision between unrelated classes can never order a getter after what depends on it. Strings in dict
/// literals and list elements are data, not reads.
pub fn levels(gs: &[Getter]) -> Vec<usize> {
    let n = gs.len();
    let mut by_key: std::collections::HashMap<(&str, &str), Vec<usize>> = Default::default();
    let mut by_name: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    for (i, g) in gs.iter().enumerate() { by_key.entry((&g.cls, &g.prop)).or_default().push(i); by_name.entry(&g.prop).or_default().push(i); }
    let triples: Vec<(&str, &str, &str)> = gs.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
    let reads = crate::infer::getter_reads(&triples);
    // known edges first, then the conservative ones that close no cycle
    let mut adj: Vec<Vec<usize>> = vec![vec![]; n];
    let mut loose: Vec<(usize, usize)> = vec![];
    for i in 0..n {
        let rs = reads[i].clone().unwrap_or_else(|| text_reads(&gs[i].expr));
        for r in rs {
            match &r.cls {
                Some(c) => for &j in by_key.get(&(c.as_str(), r.name.as_str())).into_iter().flatten() {
                    if !(gs[j].cls == gs[i].cls && gs[j].prop == gs[i].prop) { adj[i].push(j); }
                },
                None => for &j in by_name.get(r.name.as_str()).into_iter().flatten() {
                    if gs[j].prop != gs[i].prop { loose.push((i, j)); }
                },
            }
        }
    }
    for l in adj.iter_mut() { l.sort_unstable(); l.dedup(); }
    loose.sort_unstable(); loose.dedup();
    let mut stamp = vec![0usize; n];
    let mut tick = 0usize;
    for (i, j) in loose {
        if adj[i].contains(&j) { continue; }
        tick += 1;
        let mut todo = vec![j];
        let mut closes = false;
        while let Some(x) = todo.pop() {
            if x == i { closes = true; break; }
            if stamp[x] == tick { continue; }
            stamp[x] = tick;
            todo.extend(adj[x].iter().copied());
        }
        if !closes { adj[i].push(j); }
    }
    for l in adj.iter_mut() { l.sort_unstable(); l.dedup(); }
    let mut lv = vec![0usize; n];
    for _ in 0..n {
        let mut moved = false;
        for i in 0..n {
            for &j in &adj[i] {
                if lv[i] <= lv[j] && lv[j] + 1 <= n { lv[i] = lv[j] + 1; moved = true; }
            }
        }
        if !moved { break; }
    }
    lv
}

/// The reads of an expression that does not parse: every word of its code (the old, conservative scan).
fn text_reads(expr: &str) -> Vec<crate::infer::Read> {
    let c = code_only(expr);
    let mut out = vec![];
    let mut w = String::new();
    for ch in c.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphanumeric() || ch == '_' { w.push(ch); }
        else if !w.is_empty() { out.push(crate::infer::Read { name: std::mem::take(&mut w), cls: None }); }
    }
    out.sort(); out.dedup();
    out
}

/// The old ordering, by NAME across all classes: the reference the class-aware `levels` is tested against.
pub fn levels_by_name(gs: &[Getter]) -> Vec<usize> {
    let exprs: Vec<String> = gs.iter().map(|g| code_only(&g.expr)).collect();
    let mut lv = vec![0usize; gs.len()];
    for _ in 0..gs.len() {
        let mut moved = false;
        for i in 0..gs.len() {
            for j in 0..gs.len() {
                if gs[j].prop != gs[i].prop && reads_name(&exprs[i], &gs[j].prop) && lv[i] <= lv[j] && lv[j] + 1 <= gs.len() {
                    lv[i] = lv[j] + 1; moved = true;
                }
            }
        }
        if !moved { break; }
    }
    lv
}

/// The expression with its data strings blanked: a dict key or a list element that happens to be a getter's name is not a read of
/// it. A string that is the LAST argument of a call (`${row}['name']`) names a field: it stays.
fn code_only(expr: &str) -> String {
    let c: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len());
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\'' || c[i] == '"' {
            let q = c[i];
            let mut j = i + 1;
            while j < c.len() && c[j] != q { if c[j] == '\\' { j += 1; } j += 1; }
            let end = j.min(c.len() - 1);
            let prev = out.chars().rev().find(|x| !x.is_whitespace());
            let next = c[end + 1..].iter().find(|x| !x.is_whitespace());
            if prev == Some(',') && next == Some(&')') { out.extend(&c[i..=end]); }     // ${x}['name']: a read by name
            else { out.push(' '); for _ in i..=end { out.push(' '); } }
            i = end + 1;
        } else { out.push(c[i]); i += 1; }
    }
    out
}

/// `this.<name>` read in an expression (a whole name: `this.level` is not `this.levels`).
fn reads_this(expr: &str, name: &str) -> bool { reads_name(&expr.replace("this.", " "), name) && expr.contains(&format!("this.{name}")) }

/// A setter sees the getters as they were BEFORE the write that fired it, so one that reads a getter depending (through
/// this class's other getters) on its own trigger property reads a stale value. The loader refuses it and names the fix.
fn stale_setter_read(setters: &[OnSet], getters: &[Getter]) -> Option<String> {
    for st in setters {
        let mut exprs: Vec<&str> = vec![&st.when];
        exprs.extend(st.writes.iter().map(|w| w.2.as_str()));
        for (c, ws) in &st.els { exprs.push(c); exprs.extend(ws.iter().map(|w| w.2.as_str())); }
        let same: Vec<&Getter> = getters.iter().filter(|g| g.cls == st.cls && g.prop != st.prop).collect();
        let depends = |g: &Getter| -> bool {
            let mut seen = vec![g.prop.as_str()];
            let mut todo = vec![g];
            while let Some(x) = todo.pop() {
                if reads_this(&x.expr, &st.prop) { return true; }
                for y in &same { if !seen.contains(&y.prop.as_str()) && reads_this(&x.expr, &y.prop) { seen.push(&y.prop); todo.push(y); } }
            }
            false
        };
        for g in &same {
            if exprs.iter().any(|e| reads_this(e, &g.prop)) && depends(g) {
                return Some(format!(
                    "{c}.{p} on-setter {n} reads the getter {c}.{g}, which depends on {c}.{p}: a setter sees the getters as they were before its write, so {g} is stale there. Act from an on-setter on {c}.{g} instead",
                    c = st.cls, p = st.prop, n = st.name, g = g.prop));
            }
        }
    }
    None
}

/// Does the expression read the current time: the name `clock`, or a call `time(...)` other than `time(ref(...))` (which reads a change time, not the clock).
fn reads_now(expr: &str) -> bool {
    if reads_name(expr, "clock") { return true; }
    let t: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    t.match_indices("time(").any(|(i, _)| (i == 0 || !(t.as_bytes()[i - 1].is_ascii_alphanumeric() || t.as_bytes()[i - 1] == b'_')) && !t[i + 5..].starts_with("ref("))
}

fn reads_name(expr: &str, name: &str) -> bool {
    expr.match_indices(name).any(|(i, _)| {
        let b = expr.as_bytes();
        let before = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let j = i + name.len();
        let after = j >= b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'_');
        before && after
    })
}

/// The words of the safety rule in a refusal (set_pack tells a refusal from a pack that waits for its imports by them).
const UPDATED_PROP: &str = crate::vm::UPDATED;
const OVERRIDE_RULE: &str = "a layer overrides only what it imports";

/// How many times the start-up pass may repeat while values still change (see `rebuild`).
const REBUILD_PASSES: usize = 16;

/// What the link's owner says about a foreign entity (`Fields::apply_val`).
pub enum LinkVal { Props(serde_json::Map<String, J>), Gone, Refused(String) }

/// a block's result that is a write: the target gets what the written property holds once the round is quiet (`Fields::settle_deferred`)
struct Deferred { eid: String, wprop: String, name: String, pack: String, binds: Vec<(String, crate::vm::Item)>, lhs: String, src: Result<(String, String), String> }
/// What one setter run read and wrote (docs/waves.md, section 5c: the record the setter frontier needs; recording is `Fields::record_setters`, off by default).
/// `round` counts `run` calls, `phase` the dirty getters taken in the round (the write queue drains between two getters), `depth` the steps down the cascade from the write that began the phase (an outside write, or a getter's value): the setters of one (round, phase, depth) are one frontier.
/// `reads`/`writes` are (entity, property) pairs, sorted, each once; a birth is written as (entity, "#born"). `ran` is whether a `WHEN` branch held (a setter whose condition is false still read what the condition read).
pub(crate) struct Evaluated { r: Result<J, String>, reads: Vec<(String, String)>, nil: Option<crate::vm::Note>, locals: Vec<(String, crate::expr::V)>, layer: Option<String>, nested: Vec<(String, crate::expr::Reason)>, reads_clock: bool }
/// An evaluation made ahead: what it produced, the mutation counter and the commit counters when it was made (`Fields::spec_valid`)
pub(crate) struct Spec { ev: Evaluated, version: u64, commit_bumps: u64, commit_at: usize }
/// how many times a getter is evaluated again after a read loaded a stored entity it found missing
const FAULT_RETRIES_GETTER: usize = 8;

/// What one getter compute was (the same diagnostic): `level` is its place in the dependency order, `same_level` how many dirty getters of that level there were when it was taken (itself included), `us` the time of the compute,
/// `changed` whether its value differed from the stored one (and so was written). `order` is ONE counter for setter and getter records: getters of one level that follow each other with no setter between them are a wave a parallel engine could compute together.
#[derive(Clone, Debug)]
pub struct GetterRecord { pub order: u64, pub round: u64, pub phase: u64, pub level: usize, pub same_level: usize, pub eid: String, pub cls: String, pub prop: String, pub us: u64, pub changed: bool }

/// A setter run's undo log: the values it replaced (and whether the write took a place in `visited`), the entities it made, and where the queue and the output stood when it began.
struct Undo { writes: Vec<(String, String, J, bool)>, births: Vec<String>, receipts: Vec<J>, work: usize, out: usize, seq: i64 }

#[derive(Clone, Debug)]
pub struct SetterRecord { pub order: u64, pub eid: String, pub trigger: String, pub name: String, pub pack: String, pub seq: i64, pub round: u64, pub phase: u64, pub depth: u32, pub ran: bool, pub reads: Vec<(String, String)>, pub writes: Vec<(String, String)> }

pub struct Fields {
    /// THE ARMED SECONDS of the scheduled definitions (RAM only, re-derived at every load): `(epoch second, entity, planner property)` in time order, and the same keyed by `(entity, planner)`. `take_due` is the one wake.
    timers: std::collections::BTreeSet<(u64, String, String)>,
    armed: std::collections::HashMap<(String, String), u64>,
    /// a seat start is rebuilding the getters (`rebuild`): a one-shot whose second has passed fails there instead of running
    rebuilding: bool,
    /// PARALLEL GETTERS (docs/waves.md, 5e): with `getter_threads` > 1 the dirty getters behind the one the loop takes are evaluated ahead on that many threads (the first of them, this thread among them) against the state of the moment, and
    /// kept in `spec` with the mutation counter and the cells they read. The loop still takes the getters in the serial order and uses a kept evaluation only if nothing it depends on has changed since (`spec_valid`); a getter
    /// of which nothing is kept is computed as before. 1 = off.
    pub getter_threads: usize,
    pool: Option<crate::pool::Pool>,
    /// a getter is evaluated ahead only when the batch is expected to take at least this many microseconds (its own last times, summed): threads cost a few tens of microseconds to start
    pub prefetch_min_us: u64,
    spec: std::collections::HashMap<(usize, String, usize), Spec>,
    last_us: std::collections::HashMap<usize, u64>,
    commit_log: Vec<(String, String)>,
    commit_bumps: u64,
    /// evaluations made ahead / used / dropped as stale (`Host::parallel_stats`)
    pub spec_stats: (u64, u64, u64),
    spec_log: Option<std::time::Instant>,
    /// Record, for every setter run, what it read and wrote (`SetterRecord`); off by default and then free. The records wait in `setter_records` until the host takes them.
    pub record_setters: bool,
    pub setter_records: Vec<SetterRecord>,
    rec_writes: Option<Vec<(String, String)>>,
    pub getter_records: Vec<GetterRecord>, rec_order: u64,
    rec_round: u64, rec_phase: u64, cur_depth: u32, depth_of: std::collections::HashMap<i64, u32>,
    pub setters: Vec<OnSet>,
    /// the llm calls the plan fields asked for (the effect that is not a prop write)
    pub calls: Vec<J>,
    /// the writes setters made to an entity ANOTHER namespace owns (`(id, prop, value, the writer's entity)`): not made here, handed over by the host to the owner (docs/graph-link.md, "Writes are forwarded to the owner")
    pub fwd: Vec<(String, String, J, String)>,
    /// per writer: its forwarded writes the owner has not answered yet (the derived property `outbox` of the writer, docs/graph-link.md)
    outbox: std::collections::HashMap<String, i64>,
    pub writes: u64,
    /// how many entities a pack's install or removal looked a `failed` key up for (`reconcile_failed`): the cost a scratch pack must not pay per entity of the store
    pub reconcile_checks: u64,
    /// how many times `getters_of` asked how near a getter's class is to an entity (the cost of an entity arriving: one per getter was hundreds of ISA walks per entity)
    pub rank_checks: std::sync::atomic::AtomicU64,
    /// row 4: the recall policy's dial guards (recall.rs) are on; the pipeline itself is c1f
    pub recall: bool,
    /// row 5: written calls (adapters.rs) are on; the calls they asked the host to run
    pub adapters: bool,
    /// THE DERIVATION MODE (docs/field-as-derivation.md): the field is a pure cache — every property is a getter and a class's
    /// vocabulary IS its declared getters. A getter that reads a name no getter defines is refused (the add side of the closure).
    /// Set by the host from the boot fact `field_derivation`; off until the packs migrate.
    pub derivation: bool,
    /// THE UNCOVERED GETTERS (docs/field-as-derivation.md): the read-graph sinks (no getter, no setter reads them), recomputed at
    /// each `compose`. An uncovered getter that recomputes to a new value is a SIGNAL for the reactive loop.
    uncovered: crate::vm::UncoveredMap,
    props: crate::vm::PropsMap,
    /// THE SIGNAL LOG: the uncovered getters that reevaluated, batched as `{seq, eid, cls, prop, value}` (bounded, like the journal).
    /// The reactor reads it (via the host) instead of the authored change feed.
    pub sink_log: std::collections::VecDeque<J>,
    sink_seq: u64,
    /// the CAUSE of the current round: the writer of the write that started it (the round-origin writer). Stamped on each
    /// signal (docs/signals.md) so a mind ignores the signals its own writes caused (`by == its own label`).
    round_by: String,
    /// getters that BECAME uncovered at the last compose (they lost their last reader): their current value is to be signaled
    /// (docs/field-as-derivation.md). Flushed by the host after a drain.
    pending_uncovered: Vec<(String, String)>,
    /// THE ENGINE-PROVIDED VOCABULARY (docs/field-as-derivation.md, the full rewrite): the property names the ENGINE provides (driver
    /// and host outputs, over ports). The closure treats a getter's read of one as defined — the engine is its home, not a pack getter.
    pub engine_props: std::collections::HashSet<String>,
    /// Packs loaded from the dist FILES at boot (the engine's own program): the closure does NOT guard them — it guards what the MODEL
    /// authors at runtime (docs/field-as-derivation.md). The closure keeps the MODEL's authored graph honest, not the shipped engine.
    pub boot_packs: std::collections::HashSet<String>,
    pub method_calls: Vec<J>,
    /// row 6: self's learned triggers (learn.rs) are on
    pub learn: Option<crate::learn::Learner>,
    /// last value each guarded dial accepted
    pub accepted: std::collections::HashMap<String, J>,
    /// (entity, prop) pairs written by the field in the current round (one outside write's react)
    pub visited: std::collections::HashSet<(String, String)>,
    /// What the setter run in progress wrote and made, so an error can undo it (docs/waves.md, 5f).
    undo: Option<Undo>,
    /// loop refusals: the write that was refused at a revisit, and why
    pub refusals: Vec<J>,
    /// every write the field made (getters, setters, receipts), in order, until the host drains it:
    /// {eid, prop, new, writer}. The host applies them to its store (fields_live.py).
    pub out: Vec<J>,
    /// entities a write of `retire = true` asked to remove (any writer): the host removes each (the engine's entity, its stored row) after it drains `out`
    pub retired: Vec<String>,
    /// the host takes the door's requests itself (to journal them, then `arrive`): a round leaves them in the store
    pub inbound_by_host: bool,
    /// the native seat has no model-call effect (the host drops `calls`): a write of `membrane::llm.call` is refused with a receipt there; the browser engine hands `calls` to its page
    pub calls_refused: bool,
    /// how many `APPLY` blocks are being run inside one another (a guard: 32)
    apply_depth: u32,
    /// the last write a block made (the entity and the property), or the refusal of it: what `<target> = eval(<text>)` hands back when the block ends in a write
    last: Option<Result<(String, String), String>>,
    /// results waiting for the round to be quiet: each is the target to write, and the property whose value (after the whole setter hierarchy ran) it gets
    deferred: Vec<Deferred>,
    /// the setter below the one that is running (what `super` runs); saved and restored around each run of one
    below: Option<Box<OnSet>>,
    /// eid -> (setter, reason, the receipt's own number): the last `refused` receipt a setter left on its entity, so the setter's next good write can clear it (RAM only)
    refused_by: std::collections::HashMap<String, (String, String)>,
    receipt_n: u64,
    /// getters declared in cliffhanger, their levels, and their inputs: (eid, field) read -> instances (eid, getter)
    pub getters: Vec<Getter>,
    glevel: Vec<usize>,
    deps: crate::fastmap::Map<(String, String), std::collections::BTreeSet<(String, usize)>>,
    reads: crate::fastmap::Map<String, crate::fastmap::Map<usize, Vec<(String, String)>>>,
    /// AN EVICTED ENTITY STAYS SUBSCRIBED: when the memory policy unloads an entity, what its getters read is remembered here (what is read -> the sleeping readers). A change of it wakes them (`woken`), so a change travels through a chain of evicted entities.
    sleeping: std::collections::HashMap<(String, String), std::collections::BTreeSet<String>>,
    sleep_keys: std::collections::HashMap<String, Vec<(String, String)>>,
    woken: std::collections::BTreeSet<String>,
    /// a wake chain is under way in this run (a result arrived and woke someone): the changes it causes wake their sleepers too
    wake_chain: bool,
    /// the value a sleeping getter had when its entity left: when the entity is back, the getter fires its setters only if its value is NOT this one (it changed while the entity was away); a plain load is quiet
    sleep_old: std::collections::HashMap<(String, String), J>,
    dirty: std::collections::BTreeSet<(usize, String, usize)>,
    /// entities whose getters are registered; `primed` once the start-up rebuild ran
    known: std::collections::HashSet<String>,
    primed: bool,
    /// getters a pack load changed or added since the last prime: `sync` computes them for the entities that exist
    fresh: Vec<usize>,
    /// cliffhanglet packs loaded at runtime (name -> its setters and getters), after the built-in goal graph
    packs: std::collections::BTreeMap<String, crate::syntax::Pack>,
    /// the c1f text each loaded pack was made from (what `Pack:<name>.py` shows)
    pack_src: std::collections::BTreeMap<String, String>,
    /// class -> the pack that owns it; pack -> the packs it imports; packs that aren't active, and why
    owner: std::collections::HashMap<String, String>,
    imports: std::collections::HashMap<String, Vec<String>>,
    pub pack_errors: std::collections::BTreeMap<String, String>,
    /// the order packs were first loaded in: earlier packs keep the classes they own (a pack can't take a class
    /// by its name sorting first)
    load_order: Vec<String>,
    /// PRIVILEGE: pack -> who granted it (docs/c1f-layers.md). A privileged pack is exempt from rule B (it may write and create any class)
    /// and from nothing else: rule A (only the owner declares getters and setters on a class) is `compose`'s and stays.
    granted: std::collections::BTreeMap<String, String>,
    /// the class `Error` bookkeeping (docs/c1f-error.md): the derived writes a `compute` made (the round's loop takes them into its queue), how many times each entity's
    /// class entry flipped in this run, the entities whose flip was held back until the run ends, and whether a run is going (only a run can loop)
    late: Vec<Write>,
    flips: std::collections::HashMap<String, u8>,
    class_deferred: std::collections::BTreeSet<String>,
    /// entities that arrived (restored, loaded) holding a `failed`: its entries are checked against the getters at the next run
    recon: std::collections::BTreeSet<String>,
    in_run: bool,
    /// LAYERS: eid -> prop -> the pack whose arm supplied a layered getter's value
    layer_of: crate::fastmap::Map<String, crate::fastmap::Map<String, String>>,
    /// the target (eid, prop) -> the (pack, setter) that wrote it FIRST this round: a stacked setter of another pack skips its write to it
    /// `+=`: the setter run that appended to (target, prop) this round, so that the run's further appends are one write and not a loop
    appended: std::collections::HashMap<(String, String), (u64, std::collections::HashSet<(String, String)>)>,
    /// the queued writes (their seq) that carry an addition for an `on-append`, not a value
    additions: std::collections::HashSet<i64>,
    /// the queued writes (their seq) of one key of a map property: the key
    keyed: std::collections::HashMap<i64, String>,
    /// the key binding of the keyed handler that is running
    key_bind: Option<(String, String)>,
    run_no: u64,
    claimed: std::collections::HashMap<(String, String), (String, String, String, String)>,   // (target, prop) -> (pack, setter, the trigger's entity, the trigger's property): who wrote it first, and for which write
    /// skipped writes (eid, prop, pack, setter) -> the pack that overrode it, as `why_layer` tells
    skipped: std::collections::BTreeMap<(String, String, String, String), String>,
    /// class -> its storage mode, from the active owner packs' VIRTUAL / RESIDENT header lines (`compose`)
    storage: crate::vm::StorageMap,
    /// the classes the active packs `EXPORT`: their entities are shown to the peers that import the pack
    exported: std::collections::HashSet<String>,
    members: crate::vm::MembersMap,
    verbs: crate::vm::VerbsMap,
    facets: crate::vm::FacetMap,
    defs: crate::vm::DefsMap,
    lazy: crate::vm::LazyMap,
    /// the lazy getters as written (their expressions are read by the eager ones that read them: the levels see through them)
    lazy_getters: Vec<Getter>,
    /// stored entities loaded in the middle of a round whose getters have no value yet (a row holds none): the first write that reaches one computes them before its setters run (`compute_dirty_of`)
    loaded: std::collections::HashSet<String>,
    /// stored entities loaded this run: the FIRST value a getter gets after a load is not a change (the row used to hold it), so no setter hears it (`emit_getter`); cleared when the run is quiet
    quiet_load: std::collections::HashSet<String>,
    /// some getter has read an `updated_<prop>` (never reset): only then does a write also mark that name (one flag test per write otherwise)
    time_read: bool,
    /// class -> dtype of the MAPPED classes (`MAPPED <Class> f16`: their `v` lives in the native vector store, vecstore.rs); shared with the core
    mapped: crate::vm::MappedMap,
    /// set while the setters of a write on a VIRTUAL entity run: what they write to a stored entity is marked `virt` in `out`, so the host journals it as an
    /// outside write (the virtual trigger is not in the journal, a replay could not derive it again)
    trigger_virtual: bool,
    /// the graph link's subscription table (link.rs)
    link: crate::link::LinkSubs,
}

/// How a class is stored (docs/cliffvm.md, "Storage modes"): its OWN class (the eid's), declared by the pack that owns it.
pub use crate::vm::Storage;

/// A storage line of pack `n` (`VIRTUAL X` / `RESIDENT X`) that the pack may not make: the class belongs to another pack, which alone declares its mode.
/// The text says what to do, for a pack written by a model.
fn storage_conflict(n: &str, p: &crate::syntax::Pack, owner: &std::collections::HashMap<String, String>, packs: &std::collections::BTreeMap<String, crate::syntax::Pack>) -> Option<String> {
    let mapped: Vec<String> = p.mapped.iter().map(|(c, _)| c.clone()).collect();
    for (word, list) in [("VIRTUAL", &p.virtuals), ("RESIDENT", &p.residents), ("MAPPED", &mapped)] {
        for c in list {
            let Some(o) = owner.get(c).filter(|o| *o != n) else { continue };
            let theirs = packs.get(o).map(|q| if q.virtuals.contains(c) { " (it declares it VIRTUAL)" } else if q.mapped.iter().any(|(m, _)| m == c) { " (it declares it MAPPED)" } else if q.residents.contains(c) { " (it declares it RESIDENT)" } else { " (it declares no storage mode: the class is stored and loaded on demand)" }).unwrap_or("");
            return Some(format!("pack {n}: {word} {c}: pack {o} owns {c}{theirs} and only the owner of a class declares its storage mode. Remove the line from pack {n}; to change the mode, change it in pack {o}"));
        }
    }
    None
}

impl Fields {
    /// Whether a write the running setter makes to `eid` comes from a VIRTUAL trigger and lands on a stored entity (then the host journals it as an outside write).
    fn from_virtual(&self, core: &Core, eid: &str) -> bool {
        self.trigger_virtual && core.docs.get(eid).map_or(false, |e| self.storage_of(&e.cls) != Storage::Virtual)
    }
    /// The `out` entry of a birth by a setter (the entity is in `core` already).
    /// `by` is the cause: the entity whose setter runs (the writer label that travels with `this`), kept for the entity (`Core::born_by`) and carried in the entry for the store and the journal.
    /// Who a birth is charged to when the setter of `eid` makes an entity (the VM rule `births_to`): the entity id in the setter entity's own `births_to` property when it holds one, else `eid` itself.
    fn cause_of(core: &Core, eid: &str) -> String {
        match core.docs.get(eid).and_then(|e| e.props.get(crate::vm::BIRTHS_TO)) { Some(J::String(s)) if !s.is_empty() => s.clone(), _ => eid.to_string() }
    }
    fn born_entry(&self, core: &Core, eid: &str, cls: &str, by: &str) -> J {
        let mut o = json!({"eid": eid, "born": cls, "by": by});
        if self.from_virtual(core, eid) { o["virt"] = json!(true); }
        o
    }
    /// The classes declared with this storage mode.
    pub fn classes_with(&self, s: Storage) -> Vec<String> { let mut v: Vec<String> = self.storage.read().unwrap_or_else(|e| e.into_inner()).iter().filter(|(_, m)| **m == s).map(|(c, _)| c.clone()).collect(); v.sort(); v }
    /// The storage mode of a class (its own class, the eid's): what its OWNER pack declared; Lazy when none did.
    /// Is `cls` a class an active pack `EXPORT`s?
    pub fn is_exported_class(&self, cls: &str) -> bool { self.exported.contains(cls) }
    pub fn storage_of(&self, cls: &str) -> Storage { self.storage.read().unwrap_or_else(|e| e.into_inner()).get(cls).copied().unwrap_or(Storage::Lazy) }
    /// The class table the engine's core reads too (`Core::storage`): one shared map, written by `compose`.
    pub fn storage_handle(&self) -> crate::vm::StorageMap { self.storage.clone() }
    pub fn members_handle(&self) -> crate::vm::MembersMap { self.members.clone() }
    pub fn props_handle(&self) -> crate::vm::PropsMap { self.props.clone() }
    pub fn verbs_handle(&self) -> crate::vm::VerbsMap { self.verbs.clone() }
    pub fn uncovered_handle(&self) -> crate::vm::UncoveredMap { self.uncovered.clone() }
    /// E2: the class -> definitions+owner map the core reads at `structure(cls)`.
    pub fn facets_handle(&self) -> crate::vm::FacetMap { self.facets.clone() }
    pub fn defs_handle(&self) -> crate::vm::DefsMap { self.defs.clone() }
    /// The lazy getters of the loaded packs (the core reads them at a read: `Core::set_lazy`).
    pub fn lazy_handle(&self) -> crate::vm::LazyMap { self.lazy.clone() }
    pub fn mapped_handle(&self) -> crate::vm::MappedMap { self.mapped.clone() }
    pub fn goalgraph() -> Self {
        let mut f = Fields { timers: Default::default(), armed: Default::default(), rebuilding: false, outbox: Default::default(), verbs: Default::default(), props: Default::default(), getter_threads: 1, pool: None, prefetch_min_us: 1000, spec: Default::default(), last_us: Default::default(), commit_log: vec![], commit_bumps: 0, spec_stats: (0, 0, 0), spec_log: None, record_setters: false, setter_records: vec![], rec_writes: None, getter_records: vec![], rec_order: 0, rec_round: 0, rec_phase: 0, cur_depth: 0, depth_of: Default::default(), sleeping: Default::default(), sleep_keys: Default::default(), woken: Default::default(), wake_chain: false, sleep_old: Default::default(), apply_depth: 0, last: None, deferred: vec![], below: None, link: Default::default(), setters: on_setters(), calls: vec![], fwd: vec![], writes: 0, reconcile_checks: 0, rank_checks: Default::default(), recall: false, adapters: false, derivation: false, uncovered: Default::default(), sink_log: Default::default(), sink_seq: 0, round_by: String::new(), pending_uncovered: vec![], engine_props: Default::default(), boot_packs: Default::default(), method_calls: vec![], learn: None, accepted: Default::default(), visited: Default::default(), undo: None, refusals: vec![], out: vec![], retired: vec![], inbound_by_host: false, calls_refused: false, refused_by: Default::default(), receipt_n: 0,
            getters: vec![], glevel: vec![], deps: Default::default(), reads: Default::default(), dirty: Default::default(),
            known: Default::default(), primed: false, fresh: vec![], late: vec![], flips: Default::default(), class_deferred: Default::default(), recon: Default::default(), in_run: false, packs: Default::default(), pack_src: Default::default(),
            appended: Default::default(), additions: Default::default(), keyed: Default::default(), key_bind: None, run_no: 0, owner: Default::default(), exported: Default::default(), imports: Default::default(), pack_errors: Default::default(), load_order: vec![], granted: Default::default(), layer_of: Default::default(), claimed: Default::default(), skipped: Default::default(), storage: Default::default(), members: Default::default(), facets: Default::default(), defs: Default::default(), lazy: Default::default(), lazy_getters: vec![], loaded: Default::default(), quiet_load: Default::default(), time_read: false, mapped: Default::default(), trigger_virtual: false };
        let gg = crate::syntax::parse_full(crate::translate::GOALGRAPH_CH).expect("packs/goalgraph.c1f parses");
        f.packs.insert("goalgraph".into(), gg);
        f.load_order.push("goalgraph".into());
        f.register_boot_pack("goalgraph");   // it is the ENGINE's own built-in pack (translate::GOALGRAPH_CH): the closure does not guard it
        f.compose();
        f
    }

    /// Load (or replace) a named `.c1f` pack. A pack that doesn't parse is refused and nothing changes. The setters
    /// and getters are the built-in goal graph's, then each pack's in name order.
    pub fn set_pack(&mut self, name: &str, src: &str) -> Result<(), String> {
        let p = crate::syntax::parse_full(src).map_err(|e| format!("pack {}: {}", name, e))?;
        if let Some(n) = &p.name { if n != name { return Err(format!("pack {}: its PACK line says {}", name, n)); } }
        if let Some(g) = p.getters.iter().find(|g| crate::vm::vm_provided(&g.prop).is_some()) {
            return Err(format!("pack {}: {}.{} is a getter of a name the VM provides ({}): a read of `{}` always answers the VM's value, so the getter would never be read; pick another name", name, g.cls, g.prop, crate::vm::vm_provided(&g.prop).unwrap_or(""), g.prop));
        }
        if let Some(e) = stale_setter_read(&p.setters, &p.getters) { return Err(format!("pack {}: {}", name, e)); }
        if let Some(g) = p.getters.iter().find(|g| g.lazy && g.sched.is_some()) { return Err(format!("pack {}: {}.{} is a lazy getter: it is computed where it is read, so it has no run of its own to put on a clock", name, g.cls, g.prop)); }
        {   // the schedule line: a ring of anchors is refused, naming it
            let others = self.packs.iter().filter(|(n, _)| n.as_str() != name).map(|(_, q)| q);
            if let Some(ring) = schedule_ring(others.chain(std::iter::once(&p))) { return Err(format!("pack {}: schedule ring: {}", name, ring)); }
        }
        // the same check across the layers: this pack's setters against the getters of every other pack, and the other packs' setters against
        // this pack's getters (an arm it adds to a lower getter can make that getter depend on a lower setter's trigger)
        {
            let others_s = self.setters.iter().filter(|st| st.pack != name);
            let others_g = self.getters.iter().filter(|g| g.pack != name);
            let sets: Vec<OnSet> = others_s.cloned().chain(p.setters.iter().cloned()).collect();
            let gets: Vec<Getter> = others_g.cloned().chain(p.getters.iter().cloned()).collect();
            if let Some(e) = stale_setter_read(&sets, &gets) { return Err(format!("pack {}: {}", name, e)); }
        }
        let old = self.packs.insert(name.to_string(), p);
        let old_src = self.pack_src.insert(name.to_string(), src.to_string());
        if !self.load_order.iter().any(|n| n == name) { self.load_order.push(name.to_string()); }
        self.compose();
        if let Some(e) = self.pack_errors.get(name).cloned() {
            // an import problem: a pack that was active stays as it was; a new one waits for its imports
            match old {
                Some(o) => { self.packs.insert(name.to_string(), o); if let Some(t) = old_src { self.pack_src.insert(name.to_string(), t); } self.compose(); }
                None if e.contains("belongs to pack") || e.contains(OVERRIDE_RULE) => { self.packs.remove(name); self.pack_src.remove(name); self.load_order.retain(|n| n != name); self.compose(); }
                None => {}                           // a new pack waiting for an import stays, and activates when it arrives
            }
            return Err(e);
        }
        Ok(())
    }

    /// Whether the named pack is loaded and ACTIVE (its imports are met, no composition error against it).
    pub fn pack_active(&self, name: &str) -> bool { self.packs.contains_key(name) && !self.pack_errors.contains_key(name) }
    pub fn has_pack(&self, name: &str) -> bool { self.packs.contains_key(name) }
    /// The c1f text the loaded pack was made from.
    pub fn pack_source(&self, name: &str) -> Option<&str> { self.pack_src.get(name).map(String::as_str) }
    /// Whether an active pack owns (declares) the class.
    pub fn owns_class(&self, cls: &str) -> bool { self.owner.contains_key(cls) }

    pub fn remove_pack(&mut self, name: &str) -> bool {
        let had = self.packs.remove(name).is_some();
        self.pack_src.remove(name);
        self.load_order.retain(|n| n != name);
        if had { self.compose(); }
        had
    }

    /// Remove a pack AND clear what its getters left on entities: a getter's value is a plain property once the getter is gone, and a stale value
    /// of a pack that no longer exists must not linger. Derived writes of none (journal-neutral); a property another pack still computes stays.
    pub fn remove_pack_clean(&mut self, core: &mut Core, host: &dyn Host, name: &str, now: f64, seq: &mut i64) -> bool {
        let gone = self.pack_getters(name);
        let had = self.remove_pack(name);
        self.clear_gone(core, host, gone, now, seq);
        had
    }

    /// Replace a pack's text AND clear what a getter of the OLD text left when the NEW text lacks it (the same cleanup as a removal).
    pub fn set_pack_clean(&mut self, core: &mut Core, host: &dyn Host, name: &str, src: &str, now: f64, seq: &mut i64) -> Result<(), String> {
        let before = self.pack_getters(name);
        let r = self.set_pack(name, src);
        self.clear_gone(core, host, before, now, seq);        // a refused text changes nothing: every getter is still there, nothing clears
        r
    }

    fn pack_getters(&self, name: &str) -> Vec<(String, String)> {
        self.packs.get(name).map(|p| p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone()))
            .chain(p.getters.iter().filter(|g| g.sched.is_some()).map(|g| (g.cls.clone(), armed_prop(&g.prop))))
            .chain(p.setters.iter().filter(|s| s.sched.is_some()).map(|s| (s.cls.clone(), armed_prop(&s.name)))).collect()).unwrap_or_default()
    }

    /// Turn the derivation mode on/off (the host reads the boot fact `field_derivation`).
    pub fn set_derivation(&mut self, d: bool) { self.derivation = d; }
    /// The cause stamped on the signals of the next round (docs/signals.md): the host passes a birth's writer here, which the
    /// birth round (an `arrive` + a `settle` with no triggering write) would otherwise leave empty.
    pub fn set_round_by(&mut self, by: &str) { self.round_by = by.to_string(); }
    /// Register an ENGINE-PROVIDED name (a driver/host output exposed over a port): the closure treats a getter's read of it as
    /// defined (docs/field-as-derivation.md, the full rewrite).
    pub fn register_engine_prop(&mut self, name: &str) { self.engine_props.insert(name.to_string()); }

    /// Mark a pack as the ENGINE's own (loaded from the dist files at boot): the closure does not guard it (docs/field-as-derivation.md).
    pub fn register_boot_pack(&mut self, name: &str) { self.boot_packs.insert(name.to_string()); }

    /// Whether a setter targets `(class, prop)`: a write to it has a home (the setter). The WRITE side of the closure rule
    /// (docs/field-as-derivation.md): under derivation a write with no setter is refused.
    pub fn has_setter(&self, cls: &str, prop: &str) -> bool { self.setters.iter().any(|s| s.cls == cls && s.prop == prop) }

    /// THE UNCOVERED GETTERS (docs/field-as-derivation.md): the declared getters NO other getter and NO setter reads — the
    /// SINKS of the read graph. The reactive loop reacts to THESE (an unconsumed derivation) instead of the raw change feed.
    /// A getter read by anything that routes the data elsewhere is covered; a getter that reads itself (its fallback arm) does
    /// not cover itself. `(Class, prop)`, sorted.
    pub fn uncovered_getters(&self) -> Vec<(String, String)> {
        let triples: Vec<(&str, &str, &str)> = self.getters.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
        let reads = crate::infer::getter_reads(&triples);
        let mut read: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        for (i, g) in self.getters.iter().enumerate() {
            let rs = reads.get(i).and_then(|r| r.clone()).unwrap_or_else(|| text_reads(&g.expr));
            for r in rs {
                match &r.cls {
                    Some(c) => { if !(c == &g.cls && r.name == g.prop) { read.insert((c.clone(), r.name.clone())); } }
                    // an unknown-class read (`${some_text}['name']`: the receiver's class is not known) conserves only the READER'S OWN class, never every class's
                    // getter of that name. The blanket cover silently swallowed `Vm:<ns>.recall` -- the mind's memory: the page's recall part reads `['recall']` on a
                    // dynamically-typed body, which covered the peer root's recall getter too, so it never signalled and the mind forgot between turns.
                    None => { if r.name != g.prop { read.insert((g.cls.clone(), r.name.clone())); } }
                }
            }
        }
        // a setter body reading a getter covers it too (it routes the value elsewhere)
        for s in &self.setters {
            let mut exprs: Vec<&str> = vec![s.when.as_str()];
            for (_, _, v) in &s.writes { exprs.push(v.as_str()); }
            for (cond, ws) in &s.els { exprs.push(cond.as_str()); for (_, _, v) in ws { exprs.push(v.as_str()); } }
            for g in &self.getters { if exprs.iter().any(|e| reads_this(e, &g.prop)) { read.insert((g.cls.clone(), g.prop.clone())); } }
        }
        let mut out: Vec<(String, String)> = self.getters.iter().map(|g| (g.cls.clone(), g.prop.clone())).filter(|k| !read.contains(k)).collect();
        out.sort(); out.dedup();
        out
    }

    /// Recompute the uncovered set from the current getters/setters; remember the ones that BECAME uncovered (they lost their last
    /// reader: their current value is now unhandled and is to be signaled, docs/field-as-derivation.md).
    fn refresh_uncovered(&mut self) {
        let new: std::collections::HashSet<(String, String)> = self.uncovered_getters().into_iter().collect();
        let mut slot = self.uncovered.write().unwrap_or_else(|e| e.into_inner());
        for k in new.difference(&slot) { self.pending_uncovered.push(k.clone()); }
        *slot = new;
    }

    /// Emit a signal for each getter that BECAME uncovered (its current value is now unhandled). Called by the host after a drain.
    pub fn flush_uncovered_signals(&mut self, core: &Core) {
        let pend = std::mem::take(&mut self.pending_uncovered);
        for (cls, prop) in pend {
            let mut eids: Vec<String> = core.docs.iter().filter(|(_, e)| e.cls == cls).map(|(k, _)| k.clone()).collect();
            eids.sort();
            for eid in eids {
                let v = core.docs.get(&eid).and_then(|d| d.props.get(&prop)).cloned().unwrap_or(J::Null);
                self.sink_seq += 1;
                let row = json!({"seq": self.sink_seq, "eid": eid, "cls": cls, "prop": prop, "value": v, "by": self.round_by});
                self.sink_log.push_back(row);
                if self.sink_log.len() > 4096 { self.sink_log.pop_front(); }
            }
        }
    }

    /// THE ADD side of the closure rule (docs/field-as-derivation.md): the names a pack's getters read that NO loaded getter
    /// defines (and no VM-provided name or builtin provides). Under derivation the vocabulary IS the declared getters, so any
    /// such read is a getter the model meant to define — the caller refuses the pack and reports these (the model defines them
    /// and reloads: the park-and-retry of the add side). `Class.name` for a class-known read, the bare name otherwise.
    pub fn undefined_reads(&self, name: &str) -> Vec<String> {
        let Some(p) = self.packs.get(name) else { return vec![] };
        let triples: Vec<(&str, &str, &str)> = p.getters.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
        let reads = crate::infer::getter_reads(&triples);
        let mut out: Vec<String> = vec![];
        for (i, g) in p.getters.iter().enumerate() {
            let rs = reads.get(i).and_then(|r| r.clone()).unwrap_or_default();   // an unparseable getter has no trustworthy reads: skip it (a word-scan of its text over-reads, e.g. SQL)
            for r in rs {
                if r.name.is_empty() || !r.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || crate::vm::vm_provided(&r.name).is_some() || r.name == "parents" || self.engine_props.contains(&r.name) { continue; }   // metadata, an engine-provided port value, or not a property name (a SQL/dict string)
                let defined = match &r.cls {
                    Some(c) => self.getters.iter().any(|gg| gg.cls == *c && gg.prop == r.name),
                    None => self.getters.iter().any(|gg| gg.prop == r.name),
                };
                if !defined { out.push(if let Some(c) = &r.cls { format!("{c}.{}", r.name) } else { r.name.clone() }); }
            }
        }
        out.sort(); out.dedup();
        out
    }

    /// The active getters (in OTHER packs) that read — directly or through a chain — a getter `name` defines: the reverse of the
    /// read graph (`infer::getter_reads`), taken to its transitive closure. The REMOVE side of the closure rule
    /// (docs/field-as-derivation.md): a definition other getters read may not be unloaded on its own — the caller REFUSES and
    /// reports these; the engine never cascades. Returns `Class.prop` names, sorted, the removed pack's own getters excluded.
    /// THE ADD side, for `compose` (docs/field-as-derivation.md): the names a pack's getters read that no getter in `defined`
    /// (the getters of the packs active so far) and no getter of the pack ITSELF defines, excluding VM-provided names. The pack
    /// stays inactive (parked) until the missing getters arrive — then compose activates it (auto-run), no reload needed.
    fn pack_undefined_reads(&self, name: &str, defined: &std::collections::HashSet<(String, String)>) -> Vec<String> {
        let Some(p) = self.packs.get(name) else { return vec![] };
        let own: std::collections::HashSet<(String, String)> = p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone()))
            .chain(p.setters.iter().map(|s| (s.cls.clone(), s.prop.clone())))
            .chain(p.setters.iter().flat_map(|s| s.writes.iter().map(|w| crate::syntax::written(&w.1)).filter(|pr| !pr.is_empty() && pr.chars().all(|c| c.is_alphanumeric() || c == '_')).map(move |pr| (s.cls.clone(), pr.to_string()))).collect::<Vec<_>>())
            .collect();
        let triples: Vec<(&str, &str, &str)> = p.getters.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
        let reads = crate::infer::getter_reads(&triples);
        let mut out: Vec<String> = vec![];
        for (i, g) in p.getters.iter().enumerate() {
            let rs = reads.get(i).and_then(|r| r.clone()).unwrap_or_default();   // an unparseable getter has no trustworthy reads: skip it (a word-scan of its text over-reads, e.g. SQL)
            for r in rs {
                if r.name.is_empty() || !r.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || crate::vm::vm_provided(&r.name).is_some() || r.name == "parents" || self.engine_props.contains(&r.name) { continue; }   // metadata, an engine-provided port value, or not a property name (a SQL/dict string)
                let ok = match &r.cls {
                    Some(c) => defined.contains(&(c.clone(), r.name.clone())) || own.contains(&(c.clone(), r.name.clone())),
                    None => true,   // a class-unknown read (a dict key, a dynamic access): not a definite getter reference — the closure flags only class-known reads
                };
                if !ok { out.push(if let Some(c) = &r.cls { format!("{c}.{}", r.name) } else { r.name.clone() }); }
            }
        }
        out.sort(); out.dedup();
        out
    }

    /// THE WRITE SIDE of the closure rule (docs/field-as-derivation.md): the `this.<prop>` names a pack's setters WRITE that
    /// no loaded getter or setter defines (and no VM-provided name or builtin provides). Mirror of `pack_undefined_reads`: a
    /// setter writing a name with no home is parked (the model defines it). Only class-known writes (`this.<prop>`) are flagged.
    fn pack_undefined_writes(&self, name: &str, defined: &std::collections::HashSet<(String, String)>) -> Vec<String> {
        let Some(p) = self.packs.get(name) else { return vec![] };
        // the names the pack DEFINES: its getters and its setters' trigger props. NOT the props its setters write — else a name
        // a setter writes would define itself and the check would never fire.
        let own: std::collections::HashSet<(String, String)> = p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone()))
            .chain(p.setters.iter().map(|s| (s.cls.clone(), s.prop.clone())))
            .collect();
        let mut out: Vec<String> = vec![];
        for s in &p.setters {
            let bodies = std::iter::once(&s.writes).chain(s.els.iter().map(|(_, w)| w));
            for ws in bodies {
                for (tgt, field, _) in ws {
                    let prop = &crate::syntax::written(field).to_string();
                    if tgt != "this" || prop.is_empty() { continue; }                                            // only a class-known write (`this.<prop>`)
                    if !prop.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { continue; }                 // a computed/dynamic name: not a definite property
                    if crate::vm::vm_provided(prop).is_some() || prop == "parents" || self.engine_props.contains(prop) { continue; }
                    if !(defined.contains(&(s.cls.clone(), prop.clone())) || own.contains(&(s.cls.clone(), prop.clone()))) { out.push(format!("{}.{}", s.cls, prop)); }
                }
            }
        }
        out.sort(); out.dedup();
        out
    }

    pub fn pack_dependents(&self, name: &str) -> Vec<String> {
        let removed: Vec<(String, String)> = self.packs.get(name).map(|p| p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone())).collect()).unwrap_or_default();
        self.dependents_of_set(&removed, name)
    }

    /// The getters that read a definition a RELOAD of `name` would DROP (an old getter the new text lacks): the replacement's
    /// remove side. The caller refuses the reload and reports these. Empty for a text that does not parse (set_pack refuses it anyway).
    pub fn reload_dependents(&self, name: &str, new_src: &str) -> Vec<String> {
        let new_getters: std::collections::HashSet<(String, String)> = match crate::syntax::parse_full(new_src) {
            Ok(p) => p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone())).collect(),
            Err(_) => return vec![],
        };
        let removed: Vec<(String, String)> = self.packs.get(name).map(|p| p.getters.iter().map(|g| (g.cls.clone(), g.prop.clone())).filter(|k| !new_getters.contains(k)).collect()).unwrap_or_default();
        self.dependents_of_set(&removed, name)
    }

    /// The active getters (in OTHER packs) that read — directly or through a chain — any definition in `removed`, to its transitive
    /// closure. The reverse of the read graph (`infer::getter_reads`). `Class.prop` names, sorted.
    fn dependents_of_set(&self, removed: &[(String, String)], name: &str) -> Vec<String> {
        if removed.is_empty() { return vec![]; }
        let others: Vec<&Getter> = self.getters.iter().filter(|g| g.pack != name).collect();
        let triples: Vec<(&str, &str, &str)> = others.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
        let reads = crate::infer::getter_reads(&triples);
        let mut broken: std::collections::HashSet<(String, String)> = removed.iter().cloned().collect();
        let mut out: Vec<String> = vec![];
        loop {
            let mut grew = false;
            for (i, g) in others.iter().enumerate() {
                let key = (g.cls.clone(), g.prop.clone());
                if broken.contains(&key) { continue; }
                let rs = reads.get(i).and_then(|r| r.clone()).unwrap_or_else(|| text_reads(&g.expr));
                let hits = rs.iter().any(|r| match &r.cls {
                    Some(c) => broken.contains(&(c.clone(), r.name.clone())),   // `this.a` / `x.a` with the class known
                    None => broken.iter().any(|(_, p)| *p == r.name),           // a class-unknown read: conservative (any class)
                });
                if hits { broken.insert(key); out.push(format!("{}.{}", g.cls, g.prop)); grew = true; }
            }
            if !grew { break; }
        }
        out.sort(); out.dedup();
        out
    }

    fn clear_gone(&mut self, core: &mut Core, host: &dyn Host, gone: Vec<(String, String)>, now: f64, seq: &mut i64) {
        let mut work = VecDeque::new();
        let keys: std::collections::HashSet<String> = gone.iter().map(|(_, p)| p.clone()).collect();
        for (cls, prop) in gone {
            if self.has_getter(&cls, &prop) { continue; }
            let mut eids: Vec<String> = core.docs.iter().filter(|(_, e)| e.in_classes(&cls) && e.props.contains_key(&prop)).map(|(k, _)| k.clone()).collect();
            eids.sort();
            for e in eids { self.emit_unchecked(core, &mut work, &e, &prop, J::Null, "pack-removed", seq, now); }
        }
        self.reconcile_keys(core, &keys, seq, now);       // a failure of a getter the field no longer has leaves with it: only a `failed` key of a property the pack had can have lost its getter
        work.extend(std::mem::take(&mut self.late));
        if !work.is_empty() { self.new_round(); self.run(core, host, work, now, seq); }
    }

    /// Activate packs in import order: a pack is active once every pack it imports is active with the same major
    /// version, and it doesn't declare on a class another pack owns without importing that pack. A pack owns the
    /// classes it is first to declare on. The rest wait, each with its reason.
    fn compose(&mut self) {
        use std::collections::{HashMap, HashSet};
        self.pack_errors.clear();
        let mut owner: HashMap<String, String> = HashMap::new();
        let mut active: Vec<String> = vec![];
        let mut done: HashSet<String> = HashSet::new();
        let names: Vec<String> = self.load_order.iter().filter(|n| self.packs.contains_key(*n)).cloned().collect();
        // THE VOCABULARY (docs/field-as-derivation.md): every getter and setter a LOADED pack declares (its props, the props its setters
        // write) — NOT just already-active packs. This is what lets a pack read a getter defined by a pack that imports it (a mutual
        // dependency through imports); otherwise the closure parks both for ever. A read defined by NO loaded pack at all is still refused.
        let mut defined: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        // THE HOMES (the write side): the names with a PRODUCER — a getter or a setter — NOT a prop a setter merely writes.
        // A setter writing `this.<prop>` needs a home; else the write has nowhere to belong (docs/field-as-derivation.md).
        let mut homes: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        for p in self.packs.values() {
            for g in &p.getters { defined.insert((g.cls.clone(), g.prop.clone())); homes.insert((g.cls.clone(), g.prop.clone())); }
            for s in &p.setters { defined.insert((s.cls.clone(), s.prop.clone())); homes.insert((s.cls.clone(), s.prop.clone())); for (_, pr, _) in &s.writes { let pr = crate::syntax::written(pr); if !pr.is_empty() && pr.chars().all(|c| c.is_alphanumeric() || c == '_') { defined.insert((s.cls.clone(), pr.to_string())); } } }
        }
        loop {
            let mut moved = false;
            for n in &names {
                if done.contains(n) { continue; }
                let p = &self.packs[n];
                let ready = p.imports.iter().all(|(i, maj)| active.contains(i) && self.packs.get(i).map(|q| q.major()) == Some(*maj));
                if !ready { continue; }
                // THE ADD side of the closure rule under derivation (docs/field-as-derivation.md): a pack whose getters read a name
                // no ACTIVE getter defines is PARKED (not active, its reason kept) and re-tried each pass — it auto-activates when
                // another pack defines the missing getters. No reload, no rollback.
                if self.derivation && !self.boot_packs.contains(n) {
                    let missing = self.pack_undefined_reads(n, &defined);
                    if !missing.is_empty() {
                        self.pack_errors.insert(n.clone(), format!("pack {}: getters read names no active getter defines ({}): define them (docs/field-as-derivation.md)", n, missing.join(", ")));
                        continue;
                    }
                    // THE WRITE SIDE: a setter writing `this.<prop>` no loaded getter or setter defines is parked too (mirror of the read side)
                    let bad = self.pack_undefined_writes(n, &homes);
                    if !bad.is_empty() {
                        self.pack_errors.insert(n.clone(), format!("pack {}: setters write names no getter or setter defines ({}): define them (docs/field-as-derivation.md)", n, bad.join(", ")));
                        continue;
                    }
                }
                done.insert(n.clone());
                self.pack_errors.remove(n);   // it was parked in an earlier pass (a missing import or an undefined read): it activates now, so the reason goes
                moved = true;
                // RULE A: a class is defined by its owner; a declaration on it needs `IMPORT <owner>`, UNLESS the declaration overrides what a pack
                // this one imports (DIRECTLY) defines: a getter by class+property, a setter by class+property+name (docs/c1f-layers.md)
                let direct: Vec<&String> = p.imports.iter().map(|(i, _)| i).collect();   // B must be imported DIRECTLY: not transitive trust
                let overrides = |c: &str| -> bool {
                    p.getters.iter().filter(|g| g.cls == c).all(|g| direct.iter().filter_map(|q| self.packs.get(*q)).any(|o| o.getters.iter().any(|h| h.cls == g.cls && h.prop == g.prop)))
                    && p.setters.iter().filter(|s| s.cls == c).all(|s| direct.iter().filter_map(|q| self.packs.get(*q)).any(|o| o.setters.iter().any(|t| t.cls == s.cls && t.prop == s.prop && t.name == s.name)))
                };
                let foreign: Vec<String> = p.classes().into_iter().filter(|c| owner.get(c).map(|o| o != n && !p.imports.iter().any(|(i, _)| i == o) && !overrides(c)).unwrap_or(false)).collect();
                if let Some(c) = foreign.first() {
                    let o = &owner[c];
                    let maj = self.packs.get(o).map(|q| q.major()).unwrap_or(1);
                    self.pack_errors.insert(n.clone(), format!("pack {}: declares on {}, which belongs to pack {}: add IMPORT {} {} (or override only what a pack you import defines there)", n, c, o, o, maj));
                    continue;
                }
                // THE SAFETY RULE (docs/c1f-layers.md): a layer overrides only what it imports
                if let Some(why) = self.override_without_import(n, &active) { self.pack_errors.insert(n.clone(), why); continue; }
                // STORAGE MODES (docs/cliffvm.md): only the class OWNER declares VIRTUAL / RESIDENT; a storage line claims a class no pack owns yet
                if let Some(why) = storage_conflict(n, p, &owner, &self.packs) { self.pack_errors.insert(n.clone(), why); continue; }
                for c in p.virtuals.iter().chain(p.residents.iter()).chain(p.mapped.iter().map(|(c, _)| c)) { owner.entry(c.clone()).or_insert_with(|| n.clone()); }
                for c in p.classes() { owner.entry(c).or_insert_with(|| n.clone()); }
                // EXPORT (docs/c1f-layers.md, "A peer pack"): a class this pack defines or a pack it imports defines
                if let Some(c) = p.exports.iter().find(|c| owner.get(*c).map_or(true, |o| o != n && !p.imports.iter().any(|(i, _)| i == o))) {
                    let why = match owner.get(c) { Some(o) => format!("pack {n}: EXPORT {c}: pack {o} defines {c} and {n} does not import it: add IMPORT {o} {}", self.packs.get(o).map(|q| q.major()).unwrap_or(1)), None => format!("pack {n}: EXPORT {c}: no pack defines {c} (an export names a class this pack, or a pack it imports, defines)") };
                    self.pack_errors.insert(n.clone(), why);
                    continue;
                }
                active.push(n.clone());
            }
            if !moved { break; }
        }
        for n in &names {
            if done.contains(n) { continue; }
            let p = &self.packs[n];
            let why = p.imports.iter().find_map(|(i, maj)| match self.packs.get(i) {
                None => Some(format!("imports {} {}, which isn't loaded", i, maj)),
                Some(q) if q.major() != *maj => Some(format!("imports {} {}, but {} {} is loaded", i, maj, i, q.version)),
                Some(_) if !active.contains(i) => Some(format!("imports {}, which isn't active", i)),
                _ => None,
            }).unwrap_or_else(|| {
                if self.derivation && !self.boot_packs.contains(n) {
                    let missing = self.pack_undefined_reads(n, &defined);
                    if !missing.is_empty() { return format!("getters read names no active getter defines ({}): define them (docs/field-as-derivation.md)", missing.join(", ")); }
                    let bad = self.pack_undefined_writes(n, &homes);
                    if !bad.is_empty() { return format!("setters write names no getter or setter defines ({}): define them (docs/field-as-derivation.md)", bad.join(", ")); }
                }
                "its imports form a cycle".into()
            });
            self.pack_errors.insert(n.clone(), format!("pack {}: {}", n, why));
        }
        // LAYERS: a pack later in `active` is above the packs before it (an importing pack always comes after what it imports).
        // Setters: top layer first; a setter of the same class, property and name as one in a higher layer is replaced (dropped here).
        let mut setters: Vec<OnSet> = vec![];
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        let mut at_key: HashMap<(String, String, String), usize> = HashMap::new();
        for n in active.iter().rev() {
            for st in &self.packs[n].setters {
                let key = (st.cls.clone(), st.prop.clone(), st.name.clone());
                if !seen.insert(key.clone()) {
                    // replaced by a higher layer: it never runs on its own, but the replacing setter's `super` runs it (the deepest `below` takes it)
                    let mut low = st.clone(); low.pack = n.clone();
                    let mut slot = &mut setters[at_key[&key]].below;
                    while let Some(b) = slot { slot = &mut b.below; }
                    *slot = Some(Box::new(low));
                    continue;
                }
                at_key.insert(key, setters.len());
                let mut st = st.clone();
                st.pack = n.clone();
                setters.push(st);
            }
        }
        // Getters: the arms of every layer form ONE list, the top layer's first (see `Getter::layers`).
        let mut getters: Vec<Getter> = vec![];
        let mut at: HashMap<(String, String), usize> = HashMap::new();
        let mut stack: Vec<Vec<(String, Getter)>> = vec![];
        for n in &active {
            for g in &self.packs[n].getters {
                let k = (g.cls.clone(), g.prop.clone());
                match at.get(&k) {
                    Some(&i) => stack[i].push((n.clone(), g.clone())),
                    None => { at.insert(k, stack.len()); stack.push(vec![(n.clone(), g.clone())]); }
                }
            }
        }
        for mut layers in stack {
            let (lowest_pack, mut g) = layers[0].clone();
            g.pack = lowest_pack;
            g.doc = layers.iter().rev().map(|(_, l)| l.doc.clone()).find(|d| !d.is_empty()).unwrap_or_default();   // the top layer's comment, else the next one down
            if layers.len() > 1 {
                layers.reverse();                                   // the top layer first
                let mut list: Vec<(String, Option<String>, String)> = vec![];
                for (pack, lg) in &layers {
                    for (when, e) in &lg.parts {
                        list.push((pack.clone(), when.clone(), e.clone()));   // a default ends the SEARCH (`run_arms`), but the arms below it stay: `super` reads them
                    }
                }
                let parts: Vec<(Option<String>, String)> = list.iter().map(|(_, w, e)| (w.clone(), e.clone())).collect();
                g.expr = crate::syntax::fold_parts(&parts);
                g.arms = parts.len();
                g.layers = list;
            }
            if layers.len() > 1 { g.sched = layers.iter().find_map(|(_, lg)| lg.sched.clone()); }   // the top layer's schedule line is the one in force (`layers` is top first here)
            if layers.len() > 1 { g.parts = vec![]; }               // a lone layer keeps its arms: they join the other classes' arms (`arms_of`)
            getters.push(g);
        }
        self.imports = active.iter().map(|n| (n.clone(), self.packs[n].imports.iter().map(|(i, _)| i.clone()).collect())).collect();
        let mut modes: HashMap<String, Storage> = HashMap::new();
        for n in &active { for c in &self.packs[n].virtuals { modes.insert(c.clone(), Storage::Virtual); } for c in &self.packs[n].residents { modes.insert(c.clone(), Storage::Resident); } }
        *self.storage.write().unwrap_or_else(|e| e.into_inner()) = modes;
        *self.mapped.write().unwrap_or_else(|e| e.into_inner()) = active.iter().flat_map(|n| self.packs[n].mapped.iter().cloned()).collect();
        self.owner = owner;
        self.exported = active.iter().flat_map(|n| self.packs[n].exports.iter().cloned()).collect();
        {   // what `meta(eid)` names: the getters and the setters of each class
            let mut m: HashMap<String, (Vec<String>, Vec<(String, String)>)> = HashMap::new();
            for g in &getters { let e = m.entry(g.cls.clone()).or_default(); if !e.0.contains(&g.prop) { e.0.push(g.prop.clone()); } }
            for s in &setters { m.entry(s.cls.clone()).or_default().1.push((s.prop.clone(), s.name.clone())); }
            *self.members.write().unwrap_or_else(|e| e.into_inner()) = m;
            *self.verbs.write().unwrap_or_else(|e| e.into_inner()) = active.iter().flat_map(|n| self.packs[n].verbs.iter().cloned()).collect();
            crate::vm::REF_PROPS.store(active.iter().any(|n| self.packs[n].props.iter().any(|p| matches!(p.ty, crate::syntax::VerbType::Ref(_)))), std::sync::atomic::Ordering::Relaxed);
            *self.props.write().unwrap_or_else(|e| e.into_inner()) = active.iter().flat_map(|n| self.packs[n].props.iter().cloned()).collect();
        }
        {   // E2 (`structure(cls)`): the same classes with the PACK that OWNS each definition, so a model that may only author packs sees the graph's shape and who owns it
            let mut fac: HashMap<String, crate::vm::Facet> = HashMap::new();
            for g in &getters {
                let e = fac.entry(g.cls.clone()).or_insert_with(|| crate::vm::Facet { owner: self.owner.get(&g.cls).cloned().unwrap_or_default(), getters: vec![], setters: vec![] });
                if !e.getters.iter().any(|(p, _)| *p == g.prop) { e.getters.push((g.prop.clone(), g.pack.clone())); }
            }
            for s in &setters {
                let e = fac.entry(s.cls.clone()).or_insert_with(|| crate::vm::Facet { owner: self.owner.get(&s.cls).cloned().unwrap_or_default(), getters: vec![], setters: vec![] });
                e.setters.push((s.prop.clone(), s.name.clone(), s.pack.clone()));
            }
            *self.facets.write().unwrap_or_else(|e| e.into_inner()) = fac;
        }
        self.expose_definitions(&getters, &setters);
        self.setters = setters;
        // THE PLANNERS (docs/time.md, the schedule line): one hidden getter per scheduled definition, its value the second the definition is armed for
        let mut getters = getters;
        let defs: Vec<(String, String, bool, crate::syntax::Sched)> = getters.iter().filter(|g| !g.lazy).filter_map(|g| g.sched.clone().map(|sc| (g.cls.clone(), g.prop.clone(), false, sc)))
            .chain(self.setters.iter().filter_map(|st| st.sched.clone().map(|sc| (st.cls.clone(), st.name.clone(), true, sc)))).collect();
        for pl in planners(defs) { if !getters.iter().any(|g| g.cls == pl.cls && g.prop == pl.prop) { getters.push(pl); } }
        // the lazy getters are not the field's to compute: the core evaluates them where they are read (`Core::lazy_value`)
        let (lazy, getters): (Vec<Getter>, Vec<Getter>) = getters.into_iter().partition(|g| g.lazy);
        *self.lazy.table.write().unwrap_or_else(|e| e.into_inner()) = lazy.iter().map(|g| ((g.cls.to_ascii_lowercase(), g.prop.clone()), (g.expr.clone(), g.cached))).collect();
        self.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();   // the getters changed: what they kept is not theirs
        self.lazy_getters = lazy;
        self.set_getters(getters);
        // a definition that lost its line (or went) is disarmed: its planner is gone
        let live: std::collections::HashSet<&str> = self.getters.iter().filter(|g| g.plan.is_some()).map(|g| g.prop.as_str()).collect();
        self.timers.retain(|(_, _, p)| live.contains(p.as_str()));
        self.armed.retain(|(_, p), _| live.contains(p.as_str()));
    }

    /// The getters and setters EXPOSED as entities (#1143): `Getter:<Class>:<prop>`, `Setter:<Class>:<prop>:<name>[:<key>]` -> their props, a view rebuilt where the pack set changes (never
    /// stored). What read an id, or listed the class, is marked when its answer changes.
    fn expose_definitions(&mut self, getters: &[Getter], setters: &[OnSet]) {
        use crate::syntax::{APPLY, CTOR, END, FOR, KILL, LET, SUPER};
        let mut now: std::collections::BTreeMap<String, serde_json::Map<String, J>> = Default::default();
        let triples: Vec<(&str, &str, &str)> = getters.iter().map(|g| (g.cls.as_str(), g.prop.as_str(), g.expr.as_str())).collect();
        let reads = crate::infer::getter_reads(&triples);
        for (g, r) in getters.iter().zip(reads) {
            let mut packs: Vec<String> = vec![];
            for (p, _, _) in &g.layers { if !packs.contains(p) { packs.push(p.clone()); } }
            if packs.is_empty() { packs.push(g.pack.clone()); }
            let names = |v: Vec<String>| J::Array(v.into_iter().map(J::String).collect());
            let mut m = serde_json::Map::new();
            m.insert("cls".into(), json!(g.cls)); m.insert("prop".into(), json!(g.prop)); m.insert("pack".into(), json!(packs[0])); m.insert("layers".into(), names(packs));
            m.insert("doc".into(), json!(g.doc)); m.insert("lazy".into(), json!(g.lazy)); m.insert("cached".into(), json!(g.cached)); m.insert("expr".into(), json!(g.expr));
            let classes: Option<Vec<String>> = crate::expr::parse_block(&g.expr).ok().map(|n| { let mut c = n.classes(); c.sort(); c });
            // the engine's read graph takes the last text argument of a call for a field name (`instances('Note')` reads `Note`): a name that is a class the expression names is a class, not a property
            m.insert("reads".into(), r.map_or(J::Null, |r| { let mut n: Vec<String> = r.into_iter().map(|x| x.name).filter(|x| !classes.as_ref().map_or(false, |c| c.contains(x))).collect(); n.sort(); n.dedup(); names(n) }));
            m.insert("classes".into(), classes.map_or(J::Null, names));
            now.entry(format!("Getter:{}:{}", g.cls, g.prop)).or_insert(m);
        }
        for s in setters {
            let (mut writes, mut creates): (Vec<String>, Vec<String>) = (vec![], vec![]);
            for (target, prop, value) in std::iter::once(&s.writes).chain(s.els.iter().map(|(_, w)| w)).flatten() {
                if [FOR, END, APPLY, LET, SUPER].contains(&target.as_str()) || prop == KILL { continue; }
                if prop == CTOR { if let Ok(n) = crate::expr::parse_ctor(value) { if let crate::expr::Node::Ctor(c, _) = &n { creates.push(c.clone()); } } continue; }
                let w = crate::syntax::written(prop);
                if !w.starts_with('[') { writes.push(w.to_string()); }
            }
            writes.sort(); writes.dedup(); creates.sort(); creates.dedup();
            let kind = if s.on_write { "on-write" } else if s.on_append { "on-append" } else if s.on_load { "on-load" } else { "on-setter" };
            let mut m = serde_json::Map::new();
            m.insert("cls".into(), json!(s.cls)); m.insert("prop".into(), json!(s.prop)); m.insert("name".into(), json!(s.name)); m.insert("pack".into(), json!(s.pack));
            m.insert("kind".into(), json!(kind)); m.insert("doc".into(), json!(s.doc)); m.insert("key".into(), if s.key.is_empty() { J::Null } else { json!(s.key) });
            m.insert("writes".into(), json!(writes)); m.insert("creates".into(), json!(creates));
            let id = if s.key.is_empty() { format!("Setter:{}:{}:{}", s.cls, s.prop, s.name) } else { format!("Setter:{}:{}:{}:{}", s.cls, s.prop, s.name, s.key) };
            now.entry(id).or_insert(m);
        }
        // the packs of the packs folder read as `Pack:<name>` (never stored; a Pack entity of the name shadows the view)
        for n in self.boot_packs.iter().filter(|n| self.packs.contains_key(*n)) {
            let Some(src) = self.pack_src.get(n) else { continue };
            let mut m = serde_json::Map::new();
            m.insert("text".into(), json!(src));
            if let Ok(py) = crate::pyc1f::c1f_to_python(src) { m.insert("py".into(), json!(py)); }
            m.insert("loaded".into(), json!(self.pack_active(n)));
            now.insert(format!("Pack:{n}"), m);
        }
        let old = std::mem::replace(&mut *self.defs.write().unwrap_or_else(|e| e.into_inner()), now.clone());
        let mut listed = false;
        for (id, m) in &now {
            if old.get(id) == Some(m) { continue; }
            listed |= !old.contains_key(id);
            for k in m.keys().chain(old.get(id).into_iter().flat_map(|o| o.keys())).map(String::as_str).chain(["eid", "cls", "meta"]) { self.mark(id, k); }
        }
        for (id, m) in old.iter().filter(|(id, _)| !now.contains_key(*id)) {
            listed = true;
            for k in m.keys().map(String::as_str).chain(["eid", "cls", "meta"]) { self.mark(id, k); }
        }
        if listed { for c in ["Getter", "Setter", "Pack"] { self.mark(crate::vm::CLASS_READ, c); } }
    }

    /// The packs `n` imports, directly or through the packs they import.
    fn reach(&self, n: &str) -> Vec<String> {
        let mut reach: Vec<String> = vec![];
        let mut todo: Vec<String> = self.packs[n].imports.iter().map(|(i, _)| i.clone()).collect();
        while let Some(i) = todo.pop() {
            if reach.contains(&i) { continue; }
            if let Some(q) = self.packs.get(&i) { todo.extend(q.imports.iter().map(|(x, _)| x.clone())); }
            reach.push(i);
        }
        reach
    }

    /// The safety rule: `Some(why)` when pack `n` defines a getter, or a setter by the same class, property and name, that an ACTIVE pack
    /// defines too, and `n` does not import that pack (directly or through the packs it imports). (docs/c1f-layers.md)
    fn override_without_import(&self, n: &str, active: &[String]) -> Option<String> {
        let reach = self.reach(n);
        let p = &self.packs[n];
        for q in active {
            if reach.contains(q) { continue; }
            let o = &self.packs[q];
            let maj = o.major();
            if let Some(g) = p.getters.iter().find(|g| o.getters.iter().any(|h| h.cls == g.cls && h.prop == g.prop)) {
                return Some(format!("pack {n}: {}.{} getter is defined by pack {q} too: {OVERRIDE_RULE}: add IMPORT {q} {maj}", g.cls, g.prop));
            }
            if let Some(st) = p.setters.iter().find(|s| o.setters.iter().any(|t| t.cls == s.cls && t.prop == s.prop && t.name == s.name)) {
                return Some(format!("pack {n}: setter {} on {}.{} replaces pack {q}'s: {OVERRIDE_RULE}: add IMPORT {q} {maj}", st.name, st.cls, st.prop));
            }
        }
        None
    }

    /// Record a grant (`on`) or a revoke of `Pack:<name>.privileged`, with the writer that wrote it. The grant is by NAME: it holds for a pack
    /// loaded from a file or from `Pack:<name>.text`, before it is loaded and after it is removed, until a privileged writer revokes it.
    pub fn note_grant(&mut self, name: &str, on: bool, by: &str) {
        if on { self.granted.insert(name.to_string(), by.to_string()); } else { self.granted.remove(name); }
    }
    pub fn is_privileged(&self, name: &str) -> bool { self.granted.contains_key(name) }
    pub fn granted_by(&self, name: &str) -> Option<&String> { self.granted.get(name) }

    /// A write from `pack` to `Pack:<x>.privileged` is a grant: only a privileged writer makes one (a setter built outside a pack is not checked,
    /// as in `may_write`). Whatever the pack owns or imports: a pack cannot promote itself or another by owning the class Pack, or by a
    /// constructor, a computed name or a chain of setters (all of them run as the pack that declared the setter).
    fn grant_check(&self, pack: &str) -> Result<(), String> {
        if pack.is_empty() || self.is_privileged(pack) { return Ok(()); }
        Err(format!("pack {} can't grant privilege (only a privileged pack can)", pack))
    }

    /// May a setter from `pack` write an entity of class `cls`? Its own classes, an imported pack's, or a class no
    /// pack owns. A setter built outside a pack ("") is not checked.
    /// The pack that owns a class; the name may come lower-cased from a `parents` entry (`cls:alpha` is Alpha).
    fn owner_of(&self, cls: &str) -> Option<&String> {
        self.owner.get(cls).or_else(|| self.owner.iter().find(|(k, _)| k.eq_ignore_ascii_case(cls)).map(|(_, v)| v))
    }

    fn may_write(&self, pack: &str, cls: &str) -> Result<(), String> {
        if pack.is_empty() || self.is_privileged(pack) { return Ok(()); }
        match self.owner_of(cls) {
            None => Ok(()),
            Some(o) if o == pack || self.imports.get(pack).map(|v| v.contains(o)).unwrap_or(false) => Ok(()),
            Some(o) => {
                let cls = self.owner.keys().find(|k| k.eq_ignore_ascii_case(cls)).map_or(cls, |k| k.as_str());   // as declared (a `parents` entry is lower-cased)
                Err(format!("pack {} can't write {} (pack {} owns it): add IMPORT {}", pack, cls, o, o))
            }
        }
    }

    /// Rule B on an existing entity, by its class list (`parents`, #1143): allowed when ANY of its classes may be written by `pack` (it owns or
    /// imports it), or when no class has an owner; otherwise refused for the nearest owned class. A write of `parents` itself is a write.
    fn may_write_ent(&self, core: &Core, pack: &str, eid: &str) -> Result<(), String> {
        if pack.is_empty() || self.is_privileged(pack) { return Ok(()); }
        let Some(e) = core.docs.get(eid) else { return Ok(()) };
        let names: Vec<String> = e.class_names().into_iter().filter(|c| !c.eq_ignore_ascii_case(crate::vm::ERROR_CLASS)).collect();   // the VM's own Error entry is no class of the writer's
        let mut first_err = None;
        for c in &names {
            match self.may_write(pack, c) {
                Ok(()) if self.owner_of(c).is_some() => return Ok(()),
                Ok(()) => {}
                Err(w) => { first_err.get_or_insert(w); }
            }
        }
        match first_err { Some(w) => Err(w), None => Ok(()) }
    }

    /// Every class a loaded setter or getter is declared on.
    pub fn classes(&self) -> Vec<String> {
        let mut v: Vec<String> = self.setters.iter().map(|s| s.cls.clone()).chain(self.getters.iter().map(|g| g.cls.clone())).collect();
        v.sort(); v.dedup();
        v
    }

    /// The getters of the field are now `gs` (a pack was loaded or removed). A getter the new set carries unchanged keeps what the field learned of it (its
    /// values, its inputs): only the getters this load changed or added are computed again (`fresh`, by `sync`). "Unchanged" is by property name: the getters of
    /// one property stack their arms across classes, so every getter of a name whose set of getters moved counts as changed. The first set (nothing primed
    /// yet) starts from nothing, as before. An idle seat evaluates no getter, and neither does a seat whose pack load touched none of the getters it reads.
    /// The levels of the eager getters, with the lazy ones in the graph: an eager getter that reads a lazy one is above what the lazy body reads (it is computed in the reader's own evaluation).
    fn levels_through_lazy(&self, gs: &[Getter]) -> Vec<usize> {
        if self.lazy_getters.is_empty() { return levels(gs); }
        let mut all: Vec<Getter> = gs.to_vec();
        all.extend(self.lazy_getters.iter().cloned());
        let mut l = levels(&all);
        l.truncate(gs.len());
        l
    }
    /// The level of a getter of the field (None for a lazy one or an unknown one): for tests and `meta`.
    pub fn level_of(&self, cls: &str, prop: &str) -> Option<usize> { self.getters.iter().position(|g| g.cls == cls && g.prop == prop).map(|i| self.glevel[i]) }
    pub fn set_getters(&mut self, gs: Vec<Getter>) {
        let glevel = self.levels_through_lazy(&gs);
        if !self.primed || self.getters.is_empty() {
            self.glevel = glevel;
            self.getters = gs;
            self.deps.clear(); self.reads.clear(); self.dirty.clear(); self.known.clear(); self.primed = false; self.fresh.clear(); self.link.dirty = true;
            self.refresh_uncovered();
            return;
        }
        let same_prop = |a: &[Getter], b: &[Getter], prop: &str| -> bool {
            let (mut x, mut y): (Vec<&Getter>, Vec<&Getter>) = (a.iter().filter(|g| g.prop == prop).collect(), b.iter().filter(|g| g.prop == prop).collect());
            x.sort_by(|p, q| p.cls.cmp(&q.cls)); y.sort_by(|p, q| p.cls.cmp(&q.cls));
            x == y
        };
        // new index -> old index, for the getters that stay
        let mut map: std::collections::HashMap<usize, usize> = Default::default();   // old -> new
        let mut fresh: Vec<usize> = vec![];
        for (n, g) in gs.iter().enumerate() {
            let old = self.getters.iter().position(|o| o.cls == g.cls && o.prop == g.prop);
            match old {
                Some(o) if same_prop(&self.getters, &gs, &g.prop) => { map.insert(o, n); }
                _ => fresh.push(n),
            }
        }
        for set in self.deps.values_mut() { *set = std::mem::take(set).into_iter().filter_map(|(e, gi)| map.get(&gi).map(|n| (e, *n))).collect(); }
        self.deps.retain(|_, s| !s.is_empty());
        self.reads = std::mem::take(&mut self.reads).into_iter().filter_map(|(e, m)| {
            let nm: crate::fastmap::Map<usize, Vec<(String, String)>> = m.into_iter().filter_map(|(gi, v)| map.get(&gi).map(|n| (*n, v))).collect();
            (!nm.is_empty()).then_some((e, nm))
        }).collect();
        self.dirty = std::mem::take(&mut self.dirty).into_iter().filter_map(|(_, e, gi)| map.get(&gi).map(|n| (glevel[*n], e, *n))).collect();
        self.glevel = glevel;
        self.getters = gs;
        self.fresh = fresh;
        self.refresh_uncovered();   // the read-graph sinks changed with the getters (docs/field-as-derivation.md)
    }

    /// Register entities the getters haven't seen: the first time, a silent rebuild (no setters run); after that,
    /// a new entity is a birth (its getters compute, and what references it recalculates, live).
    fn sync(&mut self, core: &mut Core, now: f64, seq: &mut i64) {
        if self.getters.is_empty() { return; }
        if !self.primed { self.prime(core, now, seq); return; }
        if !self.fresh.is_empty() { let only = std::mem::take(&mut self.fresh); self.prime_getters(core, &only, now, seq); }
        if core.docs.len() == self.known.len() { return; }   // nothing new (a removal is rare: its next birth registers at the scan after)
        let mut new: Vec<String> = core.docs.keys().filter(|k| !self.known.contains(*k)).cloned().collect();
        if new.is_empty() { return; }
        new.sort();
        for e in new { self.birth(core, &e, now, seq); }
    }

    /// A new round: what the field wrote so far is forgotten (the loop guard, the first-write claims of the layers).
    fn new_round(&mut self) { self.visited.clear(); self.claimed.clear(); self.appended.clear(); self.flips.clear(); }


    // ---- the class `Error` (docs/c1f-error.md) ----------------------------------------------------------------------------------------
    // A failed property is written by the VM as TWO derived writes (writer `error`: stamped like a getter's value, never journalled): the reason into the entity's `failed`
    // dict, and the class `Error` on top of its class list (`parents`) while `failed` is not empty. Both are plain properties of the entity: they persist, a read of a
    // property in `failed` is the Error (`View::attr`), and the getter keeps recomputing under it, so a success clears the entry.

    /// How many times an entity's class entry may flip (gain, then lose, the class `Error`) inside ONE run before the rest is held until the run ends. A flip wakes the
    /// readers of the class list, and a getter whose failure depends on the class list could flip it again: the bound makes that end.
    const CLASS_FLIPS: u8 = 2;

    /// A derived write of the VM's own bookkeeping: heard and put in `out` as `emit_as` does, but queued in `late` for the loop (a `compute` has no queue of its own).
    fn derive(&mut self, core: &mut Core, eid: &str, prop: &str, new: J, seq: &mut i64, now: f64) {
        let mut tmp = VecDeque::new();
        self.emit_as(core, &mut tmp, eid, prop, new, "error", seq, now, false);
        self.late.extend(tmp);
    }

    /// Property `prop` of `eid` now fails with `reason` (or no longer does): the entry in `failed` follows, and the class entry with it.
    fn set_failure(&mut self, core: &mut Core, eid: &str, prop: &str, reason: Option<&crate::expr::Reason>, seq: &mut i64, now: f64) {
        if prop == "failed" { return; }
        let Some(e) = core.docs.get(eid) else { return };
        if e.failure(prop).as_ref() == reason { return; }
        let mut next = e.props.get("failed").and_then(|f| f.as_object()).cloned().unwrap_or_default();
        match reason { Some(r) => { next.insert(prop.to_string(), r.to_json()); } None => { next.remove(prop); } }
        self.derive(core, eid, "failed", if next.is_empty() { J::Null } else { J::Object(next) }, seq, now);
        self.sync_class(core, eid, false, seq, now);
    }

    /// The class `Error` is in the entity's list exactly while its `failed` is not empty. A flip beyond `CLASS_FLIPS` in one run is held (`class_deferred`).
    fn sync_class(&mut self, core: &mut Core, eid: &str, forced: bool, seq: &mut i64, now: f64) {
        let Some(e) = core.docs.get(eid) else { return };
        let want = e.props.get("failed").and_then(|f| f.as_object()).map_or(false, |f| !f.is_empty());
        let is_err = |n: &str| n.eq_ignore_ascii_case(crate::vm::ERROR_CLASS);
        let parents = e.props.get("parents").cloned().unwrap_or(J::Null);
        let have = crate::vm::parent_names(&parents).iter().any(|n| is_err(n));
        if want == have { return; }
        if !forced && self.in_run {
            let n = self.flips.entry(eid.to_string()).or_default();
            if *n >= Self::CLASS_FLIPS { self.class_deferred.insert(eid.to_string()); return; }
            *n += 1;
        }
        let mut rest: Vec<J> = match &parents { J::Array(a) => a.clone(), J::Null => vec![], p => vec![p.clone()] };
        rest.retain(|p| !p.as_str().map_or(false, |s| is_err(s.rsplit(':').next().unwrap_or(""))));
        let own = format!("cls:{}", e.cls.to_lowercase());
        let new = if want {
            if rest.is_empty() { rest.push(J::String(own)); }
            rest.insert(0, J::String(format!("cls:{}", crate::vm::ERROR_CLASS.to_lowercase())));
            J::Array(rest)
        } else if rest.is_empty() || (rest.len() == 1 && rest[0].as_str().map_or(false, |s| s.eq_ignore_ascii_case(&own))) { J::Null } else { J::Array(rest) };   // back to the birth default
        if forced { self.emit_quiet(core, eid, "parents", new, seq, now); } else { self.derive(core, eid, "parents", new, seq, now); }
    }

    /// A derived write that wakes nobody (not queued, no reader marked): the end of a run settling an entity whose class entry flipped too often.
    fn emit_quiet(&mut self, core: &mut Core, eid: &str, prop: &str, new: J, seq: &mut i64, now: f64) {
        let mut tmp = VecDeque::new();
        self.emit_as(core, &mut tmp, eid, prop, new, "error", seq, now, false);
    }

    /// The derived writes a `compute` made, outside a run: the readers of what they changed are marked (the loop of a run queues them instead).
    fn flush_late(&mut self) {
        for w in std::mem::take(&mut self.late) {
            self.mark(&w.eid, &w.prop);
            if w.prop == "parents" { self.mark_key(&(crate::vm::CLASS_READ.to_string(), crate::vm::ERROR_CLASS.to_string())); }
            self.mark_refs(&w.prop, &w.old, &w.new);
        }
    }

    /// An entity's `failed` names only properties it has a getter for NOW (a pack removed or redefined while it was stored, a class dropped): the others leave.
    fn reconcile_failed(&mut self, core: &mut Core, eid: &str, seq: &mut i64, now: f64) {
        let Some(e) = core.docs.get(eid) else { return };
        let Some(f) = e.props.get("failed").and_then(|f| f.as_object()) else { return };
        self.reconcile_checks += 1;
        let live: std::collections::HashSet<String> = self.getters_of(core, eid).into_iter().map(|i| self.getters[i].prop.clone()).collect();
        let gone: Vec<String> = f.keys().filter(|k| !live.contains(*k)).cloned().collect();
        for k in gone { self.set_failure(core, eid, &k, None, seq, now); }
    }

    /// `reconcile_all` for the entities whose `failed` names one of `keys` (a pack's install or removal changes the getters of those properties only: the lookup of the
    /// other entities, each against every getter, was the cost of a scratch pack, #1143).
    fn reconcile_keys(&mut self, core: &mut Core, keys: &std::collections::HashSet<String>, seq: &mut i64, now: f64) {
        if keys.is_empty() { return; }
        let mut es: Vec<String> = core.docs.iter().filter(|(_, e)| e.props.get("failed").and_then(|f| f.as_object()).map_or(false, |f| f.keys().any(|k| keys.contains(k)))).map(|(k, _)| k.clone()).collect();
        es.sort();
        for e in es { self.reconcile_failed(core, &e, seq, now); }
    }

    fn reconcile_all(&mut self, core: &mut Core, seq: &mut i64, now: f64) {
        let mut es: Vec<String> = core.docs.iter().filter(|(_, e)| e.props.contains_key("failed")).map(|(k, _)| k.clone()).collect();
        es.sort();
        for e in es { self.reconcile_failed(core, &e, seq, now); }
    }

    pub fn has_getter(&self, cls: &str, prop: &str) -> bool { self.getters.iter().any(|g| g.cls == cls && g.prop == prop) }

    /// The getters that apply to an entity for ONE property, nearest class first (the one rule: own class, `parents` in list order, the root
    /// `Entity`; ties by declaration). The first is the property's node; the rest are only the arms it falls through to.
    fn chain(&self, core: &Core, eid: &str, prop: &str) -> Vec<usize> {
        let Some(e) = core.docs.get(eid) else { return vec![] };
        if core.is_replica(eid) { return vec![]; }   // a replica is inert (docs/graph-link.md, section 2)
        let mut v: Vec<(usize, usize)> = (0..self.getters.len()).filter(|&i| self.getters[i].prop == prop)
            .filter_map(|i| class_rank(core, eid, e, &self.getters[i].cls).map(|r| (r, i))).collect();
        v.sort();
        v.into_iter().map(|(_, i)| i).collect()
    }

    /// One node per property: the nearest class's getter (its chain holds the rest).
    fn getters_of(&self, core: &Core, eid: &str) -> Vec<usize> {
        let Some(e) = core.docs.get(eid) else { return vec![] };
        if core.is_replica(eid) { return vec![]; }
        let mut best: std::collections::HashMap<&str, (usize, usize)> = Default::default();
        let names = e.class_names();
        let mut rank_of: std::collections::HashMap<&str, Option<usize>> = Default::default();   // how near a CLASS is to this entity: asked once per class, not once per getter
        for i in 0..self.getters.len() {
            let gcls = self.getters[i].cls.as_str();
            let r = *rank_of.entry(gcls).or_insert_with(|| { self.rank_checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed); class_rank_in(core, eid, e, &names, gcls) });
            let Some(r) = r else { continue };
            let b = best.entry(self.getters[i].prop.as_str()).or_insert((r, i));
            if (r, i) < *b { *b = (r, i); }
        }
        let mut v: Vec<usize> = best.into_values().map(|(_, i)| i).collect();
        v.sort_by_key(|&i| (self.glevel[i], i));
        v
    }

    /// The properties getters wrote for the entity under its OLD `parents` value that no getter of its present list writes (and that it holds).
    fn lost_props(&self, core: &Core, eid: &str, old: &J) -> Vec<String> {
        let Some(e) = core.docs.get(eid) else { return vec![] };
        let mut old_names = crate::vm::parent_names(old);
        if old_names.is_empty() { old_names.push(e.cls.clone()); }
        let mut v: Vec<String> = vec![];
        for g in &self.getters {
            if e.props.get(&g.prop).map_or(true, |x| x.is_null()) || v.contains(&g.prop) { continue; }
            if class_rank_in(core, eid, e, &old_names, &g.cls).is_none() { continue; }
            if (0..self.getters.len()).any(|i| self.getters[i].prop == g.prop && class_rank(core, eid, e, &self.getters[i].cls).is_some()) { continue; }
            v.push(g.prop.clone());
        }
        v
    }

    /// Is getter `gi` the node of its property on this entity (the nearest class's)?
    fn is_node(&self, core: &Core, eid: &str, gi: usize) -> bool {
        self.chain(core, eid, &self.getters[gi].prop).first() == Some(&gi)
    }

    /// The arms of a getter in order: (pack, WHEN or None, expression). A lone layer carries them as `parts`, a stack as `layers`.
    fn arms_of(g: &Getter) -> Vec<(String, Option<String>, String)> {
        if !g.layers.is_empty() { return g.layers.clone(); }
        if g.parts.is_empty() { return vec![(g.pack.clone(), None, g.expr.clone())]; }
        g.parts.iter().map(|(w, e)| (g.pack.clone(), w.clone(), e.clone())).collect()
    }

    /// The arms that give `prop` on this entity, in order: the nearest class's first, within a class the top layer first (a default arm still ends the SEARCH, in `run_arms`, but the arms below it stay in the list: `super` reads them).
    /// `below`: only the classes FARTHER than this rank (what `super.<prop>` of another property reads).
    fn arms_for(&self, core: &Core, eid: &str, prop: &str, below: Option<usize>) -> Vec<Arm> {
        let Some(e) = core.docs.get(eid) else { return vec![] };
        let mut list = vec![];
        for ci in self.chain(core, eid, prop) {
            let rank = class_rank(core, eid, e, &self.getters[ci].cls).unwrap_or(0);
            if below.map_or(false, |b| rank <= b) { continue; }
            for (pack, when, expr) in Self::arms_of(&self.getters[ci]) {
                list.push(Arm { pack, when, expr, rank, prop: prop.to_string() });
            }
        }
        list
    }

    /// Run a list of arms: the first whose WHEN holds supplies the value (None when no arm held). `super.<name>` inside an arm is the value of the
    /// arms BELOW it (`name` is this property: the rest of the list; another property: its arms in the classes below this arm's class), bound before the arm runs.
    fn run_arms(&self, core: &Core, host: Option<&dyn Host>, eid: &str, arms: &[Arm], now: f64, asker: &str, reads_all: &mut Vec<(String, String)>, nested: &mut Vec<(String, crate::expr::Reason)>)
        -> Option<(Result<J, String>, Option<crate::vm::Note>, Vec<(String, crate::expr::V)>, Option<String>)> {
        for (i, arm) in arms.iter().enumerate() {
            if let Some(c) = &arm.when {
                let (text, vars) = match self.bind_super(core, host, eid, arm, &arms[i + 1..], c, now, asker, reads_all, nested) {
                    Ok(x) => x, Err(n) => return Some((Ok(J::Null), Some(n), vec![], Some(arm.pack.clone()))) };
                let mut extra: Vec<(&str, J)> = vec![("clock", json!(now))];
                for (k, v) in &vars { extra.push((k.as_str(), v.clone())); }
                let ro = core.eval_traced_ro(&text, &me(eid), &extra, host, asker);
                let (rc, rd, cnil) = (ro.r, ro.reads, ro.nil);
                *nested = ro.nested;
                reads_all.extend(rd);
                // a condition over an Error is that Error: the getter is it, no arm is chosen (the next arm would hide it)
                if let Some(n @ crate::vm::Note::Error(_)) = cnil { return Some((Ok(J::Null), Some(n), vec![], Some(arm.pack.clone()))); }
                match rc {
                    Ok(v) if crate::expr::truthy(&crate::expr::from_json(&v)) => {}
                    Ok(_) => continue,
                    Err(e) => return Some((Err(e), None, vec![], Some(arm.pack.clone()))),
                }
            }
            let (text, vars) = match self.bind_super(core, host, eid, arm, &arms[i + 1..], &arm.expr, now, asker, reads_all, nested) {
                Ok(x) => x, Err(n) => return Some((Ok(J::Null), Some(n), vec![], Some(arm.pack.clone()))) };
            let mut extra: Vec<(&str, J)> = vec![("clock", json!(now))];
            for (k, v) in &vars { extra.push((k.as_str(), v.clone())); }
            let ro = core.eval_traced_ro(&text, &me(eid), &extra, host, asker);
            *nested = ro.nested;
            let (r, rd, nil, locals) = (ro.r, ro.reads, ro.nil, ro.locals);
            reads_all.extend(rd);
            return Some((r, nil, locals, Some(arm.pack.clone())));
        }
        None
    }

    /// The text of an arm with each `super.<name>` turned into a local, and the locals' values. A value from below that is still PENDING makes the
    /// whole getter pending (Err(that null)); any other null (nothing below, absent) is a null the arm reads.
    fn bind_super(&self, core: &Core, host: Option<&dyn Host>, eid: &str, arm: &Arm, rest: &[Arm], text: &str, now: f64, asker: &str, reads_all: &mut Vec<(String, String)>, nested: &mut Vec<(String, crate::expr::Reason)>)
        -> Result<(String, Vec<(String, J)>), crate::vm::Note> {
        let names = super_names(text);
        if names.is_empty() { return Ok((text.to_string(), vec![])); }
        let mut out = text.to_string();
        let mut vars = vec![];
        for name in names {
            let sub: Vec<Arm> = if name == arm.prop { rest.to_vec() } else { self.arms_for(core, eid, &name, Some(arm.rank)) };
            let local = format!("__super_{name}");
            out = replace_super(&out, &name, &local);
            let v = if sub.is_empty() { J::Null } else {
                match self.run_arms(core, host, eid, &sub, now, asker, reads_all, nested) {
                    Some((Ok(v), nil, _, _)) => {
                        if v.is_null() { if let Some(n @ crate::vm::Note::Null(crate::expr::Reason::Ent(e))) = &nil { if e.starts_with("Pending:") { return Err(n.clone()); } } }
                        if let Some(n @ crate::vm::Note::Error(_)) = nil { return Err(n); }
                        v
                    }
                    Some((Err(_), _, _, _)) | None => J::Null,
                }
            };
            vars.push((local, v));
        }
        Ok((out, vars))
    }

    /// What one evaluation of a getter produced, before anything is committed (docs/waves.md, 5e). `reads_clock`: the getter (or one it layers over) reads the clock.
    /// An evaluation reads the engine through `&Core` and writes nothing of its own, so it can be made on another thread and committed later, in the serial order.
    fn evaluate(&self, core: &Core, host: Option<&dyn Host>, eid: &str, gi: usize, now: f64) -> Evaluated {
        let g = &self.getters[gi];
        let asker = format!("{}\u{0}{}.{}", eid, g.cls, g.prop);
        // the arms of every class that applies, the nearest class's first; the first arm whose WHEN holds wins, a default ends the search
        let chain = self.chain(core, eid, &g.prop);
        let uses_super = |g: &Getter| Self::arms_of(g).iter().any(|(_, w, e)| has_super(e) || w.as_deref().map_or(false, has_super));
        let lone = chain.len() <= 1 && g.layers.is_empty() && !uses_super(g);
        let all_arms: Vec<Arm> = if lone { vec![] } else { self.arms_for(core, eid, &g.prop, None) };
        // ONE scope for the whole getter: the arms (each `WHEN`, then the value) ask in turn, and what the asker wants is what ALL of them asked; an arm that asks nothing must not let go of what the one before it asked
        #[cfg(feature = "store")]
        if let Some(st) = &core.store { st.begin_eval(&asker); }
        let mut nested = vec![];
        let (r, reads, nil, locals, layer) = if lone {
            let ro = core.eval_traced_ro(&g.expr, &me(eid), &[("clock", json!(now))], host, &asker);
            nested = ro.nested;
            (ro.r, ro.reads, ro.nil, ro.locals, None)
        } else {
            // several layers define it: the arms in order, the top layer's first; the first WHEN that holds supplies the value
            let mut reads_all = vec![];
            let res = self.run_arms(core, host, eid, &all_arms, now, &asker, &mut reads_all, &mut nested);
            let (r, nil, locals, layer) = res.unwrap_or((Ok(J::Null), None, vec![], None));   // no arm held: none, as a lone getter with no default
            (r, reads_all, nil, locals, layer)
        };
        #[cfg(feature = "store")]
        if let Some(st) = &core.store { st.end_eval(&asker); }
        let reads_clock = reads_now(&g.expr) || chain.iter().any(|&c| reads_now(&self.getters[c].expr));
        Evaluated { r, reads, nil, locals, layer, nested, reads_clock }
    }

    /// Evaluate one getter instance, record what it read as its inputs, and return its value (None on an error,
    /// with a receipt). Its own field is never an input (rule 3: own name = previous value).
    /// A read that found a stored entity missing loads it and the whole getter is evaluated again (as the evaluator did per expression before).
    fn compute(&mut self, core: &mut Core, host: Option<&dyn Host>, eid: &str, gi: usize, now: f64, seq: &mut i64) -> Option<J> {
        let g = self.getters[gi].clone();
        let _count = crate::stats::scope(crate::stats::KIND_GETTER, &g.cls, &g.prop, &g.pack, eid);   // eval accounting (stats.rs): this run, counted when it ends
        let mut tries = 0;
        let ev = loop {
            let ev = self.evaluate(core, host, eid, gi, now);
            tries += 1;
            if tries >= FAULT_RETRIES_GETTER || !core.fault_now() { break ev; }   // loaded what it looked for: once more, on it
        };
        self.commit_eval(core, eid, gi, ev, seq, now)
    }

    /// The getter the loop has taken: computed from an evaluation kept ahead of its turn when one is valid, else evaluated now. With `getter_threads` > 1 and other dirty getters behind it, those are evaluated ahead first.
    fn compute_or_spec(&mut self, core: &mut Core, host: &dyn Host, key: (usize, String, usize), now: f64, seq: &mut i64) -> Option<J> {
        let (_, e, gi) = &key;
        if self.getter_threads > 1 && !self.spec.contains_key(&key) { self.prefetch(core, host, &key, now); }
        if self.getter_threads > 1 && std::env::var("CLIFFVM_PAR_LOG").is_ok() && self.spec_log.map_or(true, |t| t.elapsed().as_secs() >= 2) { self.spec_log = Some(std::time::Instant::now()); eprintln!("parallel-getters made={} used={} dropped={} spec_kept_now={}", self.spec_stats.0, self.spec_stats.1, self.spec_stats.2, self.spec.len()); }
        if let Some(sp) = self.spec.remove(&key) {
            if !self.spec_valid(core, &sp) { self.spec_stats.2 += 1; }
            else {
                self.spec_stats.1 += 1;
                // (the evaluation was counted when it was made, on its thread)
                let v0 = core.version.load(std::sync::atomic::Ordering::Relaxed);
                let v = self.commit_eval(core, e, *gi, sp.ev, seq, now);
                self.commit_bumps += core.version.load(std::sync::atomic::Ordering::Relaxed).wrapping_sub(v0);
                return v;
            }
        }
        let t0 = std::time::Instant::now();
        let v0 = core.version.load(std::sync::atomic::Ordering::Relaxed);
        let v = self.compute(core, Some(host), e, *gi, now, seq);
        // (a getter's load of a stored entity bumps the counter too: such a bump is not a commit, and the evaluations kept before it are then invalid, which they must be)
        if self.getter_threads > 1 { self.last_us.insert(*gi, t0.elapsed().as_micros() as u64); if !self.loaded_in_compute(core, v0) { self.commit_bumps += core.version.load(std::sync::atomic::Ordering::Relaxed).wrapping_sub(v0); } }
        v
    }

    /// Whether the compute that began at counter `v0` loaded a stored entity (`core.arrived` holds what it loaded): then its bumps are not all a getter's commit.
    fn loaded_in_compute(&self, core: &Core, _v0: u64) -> bool { !core.arrived.is_empty() }

    /// Nothing the evaluation read has changed since it was made: every mutation of the entities since is a getter's own commit (counted in `commit_bumps`), and no cell those commits wrote is something it read.
    /// The reads that are not one cell have their own trigger: the class lists (`instances`) change with births, removals and class changes (the first two bump the counter outside a commit; the third is a write of `parents`),
    /// the references (`referencing(x, 'prop')`) with a write of that property, the vectors (`near`) with a write of the vector property; the answers of the store (`sql`) and the clock do not change within a run.
    fn spec_valid(&self, core: &Core, sp: &Spec) -> bool {
        let since = &self.commit_log[sp.commit_at.min(self.commit_log.len())..];
        let bumped = core.version.load(std::sync::atomic::Ordering::Relaxed).wrapping_sub(sp.version);
        if bumped != self.commit_bumps.wrapping_sub(sp.commit_bumps) { return false; }   // something other than a getter's commit changed the entities (a setter, a load, a removal)
        if since.is_empty() { return true; }
        let cells: std::collections::HashSet<&(String, String)> = since.iter().collect();
        let wrote_prop = |p: &str| since.iter().any(|(_, q)| q == p);
        for r in &sp.ev.reads {
            let (e, p) = (r.0.as_str(), r.1.as_str());
            if e == crate::vm::SQL || e == CLOCK { continue; }
            if e == crate::vm::CLASS_READ { if wrote_prop("parents") { return false; } continue; }
            if e == crate::vm::VECTORS_READ { if wrote_prop(crate::vm::VECTOR_PROP) { return false; } continue; }
            if e == crate::vm::REFS { if wrote_prop(p.split('\u{0}').next().unwrap_or("")) { return false; } continue; }
            if e.starts_with('\u{0}') { return false; }   // a kind of read this check does not know: not kept
            if cells.contains(r) { return false; }
        }
        true
    }

    /// Evaluate the getters behind the one just taken on `getter_threads` threads, against the state as it is, and keep them. Only when the batch is expected to be worth the threads (the getters' own last times), and never a getter whose
    /// class the entity no longer has or whose entity is a replica (the loop skips those). If any read looked for a stored entity that is not loaded, nothing is kept: the loop loads and evaluates serially, as ever.
    fn prefetch(&mut self, core: &mut Core, host: &dyn Host, taken: &(usize, String, usize), now: f64) {
        let want = self.getter_threads * 4;
        let mut cand: Vec<(usize, String, usize)> = vec![taken.clone()];
        for k in self.dirty.iter() {
            if cand.len() >= want { break; }
            if self.spec.contains_key(k) { continue; }
            let (_, e, gi) = k;
            if core.is_replica(e) || !core.docs.get(e).map_or(false, |d| class_rank(core, e, d, &self.getters[*gi].cls).is_some()) { continue; }
            cand.push(k.clone());
        }
        if cand.len() < 2 { return; }
        let est: u64 = cand.iter().map(|k| self.last_us.get(&k.2).copied().unwrap_or(0)).sum();
        if est < self.prefetch_min_us { return; }
        let n = self.getter_threads.min(cand.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let out: Vec<std::sync::Mutex<Option<Evaluated>>> = (0..cand.len()).map(|_| std::sync::Mutex::new(None)).collect();
        if self.pool.is_none() { self.pool = Some(crate::pool::Pool::new(self.getter_threads - 1)); }
        let me: &Fields = &*self;
        let corer: &Core = &*core;
        let work = || { crate::vm::PAR.with(|p| p.set(true)); loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= cand.len() { break; }
            let (_, e, gi) = &cand[i];
            let g = &me.getters[*gi];
            let _count = crate::stats::scope(crate::stats::KIND_GETTER, &g.cls, &g.prop, &g.pack, e);
            let ev = me.evaluate(corer, Some(host), e, *gi, now);
            *out[i].lock().unwrap_or_else(|x| x.into_inner()) = Some(ev);
        } crate::vm::PAR.with(|p| p.set(false)); };
        me.pool.as_ref().expect("pool").run(n - 1, &work);
        if core.has_wanted() { core.wanted.borrow_mut().clear(); return; }   // a read found a stored entity missing: serial from here (it is loaded when the getter is taken)
        if self.spec.is_empty() { self.commit_log.clear(); }
        let version = core.version.load(std::sync::atomic::Ordering::Relaxed);
        let at = self.commit_log.len();
        for (k, slot) in cand.into_iter().zip(out) {
            let Some(ev) = slot.into_inner().unwrap_or_else(|x| x.into_inner()) else { continue };
            self.spec_stats.0 += 1;
            self.spec.insert(k, Spec { ev, version, commit_bumps: self.commit_bumps, commit_at: at });
        }
    }

    /// Commit an evaluation: the layer it came from, its locals, the inputs it read, its value (a null remembers why, a failure goes to `failed`), the receipt of an error. The one place a getter's result enters the engine,
    /// for an evaluation made here and for one made ahead on another thread.
    fn commit_eval(&mut self, core: &mut Core, eid: &str, gi: usize, ev: Evaluated, seq: &mut i64, now: f64) -> Option<J> {
        let g = self.getters[gi].clone();
        let key = (eid.to_string(), gi);
        let Evaluated { r, reads, nil, locals, layer, nested, reads_clock } = ev;
        if self.getter_threads > 1 { self.commit_log.push((eid.to_string(), g.prop.clone())); }   // a getter's own cell is written by its commit even when its value did not change (a null's reason): a read of it is stale
        let key2 = (eid.to_string(), g.prop.clone());
        match layer {
            Some(p) => { self.layer_of.entry(eid.to_string()).or_default().insert(g.prop.clone(), p); }
            None => { if let Some(m) = self.layer_of.get_mut(eid) { m.remove(&g.prop); if m.is_empty() { self.layer_of.remove(eid); } } }
        }
        if locals.is_empty() { core.locals.remove(&key2); } else {
            core.locals.insert(key2.clone(), locals.iter().map(|(k, v)| (k.clone(), match v {
                crate::expr::V::Nil(why) => J::String(format!("null ({why})")),
                crate::expr::V::Error(why) => J::String(format!("Error ({why})")),
                v => crate::expr::to_json(v).unwrap_or(J::Null),
            })).collect());
        }
        if let Some(old) = self.reads.get_mut(eid).and_then(|m| m.remove(&gi)) {
            for k in old {
                if core.own_ns.is_some() && core.is_foreign(&k.0) { self.link.dirty = true; }
                if let Some(s) = self.deps.get_mut(&k) { s.remove(&key); if s.is_empty() { self.deps.remove(&k); } }
            }
        }
        let mut ins: Vec<(String, String)> = reads.into_iter().filter(|(e, p)| !(e == eid && *p == g.prop)).collect();
        if reads_clock { ins.push((CLOCK.into(), String::new())); }
        ins.sort(); ins.dedup();
        if !self.time_read && ins.iter().any(|(_, p)| p.starts_with(crate::vm::PROP_TIME)) { self.time_read = true; }
        for (e, p) in &ins { crate::stats::note_getter_read(e, p); }   // a read of `Activity:main`'s data is its consumer signal (stats.rs)
        if ins.iter().all(|(e, _)| e.starts_with('\u{0}') || e.is_empty()) { core.getter_reads.remove(&key2); } else { core.getter_reads.insert(key2.clone(), ins.iter().filter(|(e, _)| !e.starts_with('\u{0}') && !e.is_empty()).cloned().collect()); }
        for k in &ins { if core.own_ns.is_some() && core.is_foreign(&k.0) { self.link.dirty = true; } self.deps.entry(k.clone()).or_default().insert(key.clone()); }
        if ins.is_empty() {
            if let Some(m) = self.reads.get_mut(eid) { if m.is_empty() { self.reads.remove(eid); } }
        } else {
            self.reads.entry(eid.to_string()).or_default().insert(gi, ins);
        }
        match r {
            Ok(v) => {
                if g.plan.is_some() { self.plan_commit(core, eid, &g, &v, seq, now); }
                let mut fail: Option<crate::expr::Reason> = None;
                match &nil { Some(n) if v.is_null() => { core.note_why(&key2, Some(n)); core.nulled.remove(&key2); if let crate::vm::Note::Error(r) = n { fail = Some(r.clone()); } } _ => { core.note_why(&key2, None); if v.is_null() { core.nulled.insert(key2.clone()); } else { core.nulled.remove(&key2); } } }   // a null remembers why; a failure goes to the entity's `failed`
                { let nested = if v.is_array() || v.is_object() { nested } else { vec![] }; core.set_nested(eid, &g.prop, nested); }
                self.set_failure(core, eid, &g.prop, fail.as_ref(), seq, now);
                Some(v)
            }
            Err(e) => {
                if g.plan.is_some() { self.disarm(&(eid.to_string(), g.prop.clone())); }
                // an error is a null with the error as its reason (it no longer keeps a stale value); the receipt still says where
                let reason = format!("error in getter {}.{}: {}; the value is null", g.cls, g.prop, e);
                self.receipt(core, eid, &format!("getter:{}", g.prop), reason, J::Null, seq, now);
                let why = crate::expr::Reason::Text(e.clone());
                core.note_why(&key2, Some(&crate::vm::Note::Error(why.clone())));
                self.set_failure(core, eid, &g.prop, Some(&why), seq, now);
                Some(J::Null)
            }
        }
    }

    /// The chain behind a null: [{eid, prop, reason}] from the property asked about back to the first null that has a reason of
    /// its own (each getter on the way read the next one, and its reason is the same). Empty when the value is not null, or the
    /// property is not a getter of the entity.
    pub fn why_chain(&self, core: &Core, eid: &str, prop: &str) -> Vec<J> {
        let mut out: Vec<J> = vec![];
        let mut cur = (eid.to_string(), prop.to_string());
        let mut seen: std::collections::BTreeSet<(String, String)> = Default::default();
        loop {
            let null = core.docs.get(&cur.0).map(|e| e.props.get(&cur.1).map(|v| v.is_null()).unwrap_or(true)).unwrap_or(false);
            let gi = self.getters_of(core, &cur.0).into_iter().find(|&i| self.getters[i].prop == cur.1);
            if !null || gi.is_none() || !seen.insert(cur.clone()) { break; }
            let reason = core.reason_of(&cur);
            let mut node = json!({"eid": cur.0, "prop": cur.1, "reason": reason.as_ref().map(|r| r.text())});
            if let Some(crate::expr::Reason::Ent(e)) = &reason { node["reason_ent"] = json!(e); }   // an entity reason: its id too (an engine reason names its class)
            if let Some(l) = core.locals.get(&cur) { node["locals"] = J::Object(l.clone()); }
            out.push(node);
            let Some(r) = reason else { break };
            // the input that is itself a null getter with the same reason is where this one came from
            let next = self.reads.get(&cur.0).and_then(|m| m.get(&gi.unwrap())).and_then(|ins| ins.iter().find(|k| {
                core.reason_of(k).as_ref() == Some(&r) && core.docs.get(&k.0).map(|e| e.props.get(&k.1).map(|v| v.is_null()).unwrap_or(true)).unwrap_or(false)
            }).cloned());
            match next { Some(n) => cur = n, None => break }
        }
        out
    }

    /// Which layer supplied the value of a getter, and which writes to it were overridden (docs/c1f-layers.md). (`layer_of` is set by `compute`, `skipped` by `run_writes`).
    pub fn why_layer(&self, core: &Core, eid: &str, prop: &str) -> Vec<String> {
        let mut out = vec![];
        if core.docs.get(eid).map_or(false, |e| e.props.contains_key(prop)) {
            if let Some(p) = self.layer_of.get(eid).and_then(|m| m.get(prop)) { out.push(format!("layer: {p}")); }
            else if let Some(gi) = self.getters_of(core, eid).into_iter().find(|&i| self.getters[i].prop == prop) {
                if !self.getters[gi].pack.is_empty() { out.push(format!("layer: {}", self.getters[gi].pack)); }
            }
        }
        for ((e, p, loser, setter), by) in &self.skipped {
            if e == eid && p == prop { out.push(format!("overridden by {by}: {loser}'s {setter} write skipped")); }
        }
        out
    }

    // ---- the schedule line (docs/time.md): the armed seconds ----------------------------------------------------------------------------------------
    fn disarm(&mut self, key: &(String, String)) {
        if let Some(a) = self.armed.remove(key) { self.timers.remove(&(a, key.0.clone(), key.1.clone())); }
    }
    fn arm(&mut self, key: (String, String), at: f64) {
        self.disarm(&key);
        let a = at_key(at);
        self.timers.insert((a, key.0.clone(), key.1.clone()));
        self.armed.insert(key, a);
    }
    /// The planner of a definition computed (its value is the second it is armed for, a null with a reason when its anchor has no time): arm, disarm or fail it.
    fn plan_commit(&mut self, core: &mut Core, eid: &str, g: &Getter, v: &J, seq: &mut i64, now: f64) {
        let Some(plan) = &g.plan else { return };
        let key = (eid.to_string(), g.prop.clone());
        if let Some(n) = plan.every { self.arm(key, now + n); return; }   // a grid from the start of its first arming (a seat start, a birth, a rewrite)
        if let Some(t) = &plan.cron { match crate::cron::next(t, now) { Ok(at) => self.arm(key, at), Err(_) => self.disarm(&key) } return; }   // the next matching second from the start of its first arming
        let Some(at) = v.as_f64() else { self.disarm(&key); return };       // no time: unarmed, and the planner is the null that says why
        let fired = core.docs.get(eid).and_then(|e| e.props.get(&format!("{FIRED}{}", &g.prop[ARMED.len()..]))).and_then(|f| f.as_f64());
        if fired.map_or(false, |f| f >= at) { self.disarm(&key); return; }  // it ran for this second already (a restart finds it so)
        if at <= now && self.rebuilding {
            // a one-shot whose second passed while the seat was down is not run: it fails, with its reason
            self.disarm(&key);
            if plan.setter { self.receipt(core, eid, &plan.of, MISSED.to_string(), J::Null, seq, now); }
            else { self.set_failure(core, eid, &plan.of, Some(&crate::expr::Reason::Text(MISSED.to_string())), seq, now); }
            return;
        }
        self.arm(key, at);
    }
    /// The one wake: what is armed for `now` or earlier leaves the table, as `(entity, fired property, the second it was armed for)`, earliest first. The host writes each as an outside write.
    pub fn take_due(&mut self, now: f64) -> Vec<(String, String, f64)> {
        let mut due = vec![];
        while let Some((a, e, p)) = self.timers.first().cloned() {
            if a > at_key(now) { break; }
            self.timers.pop_first();
            self.armed.remove(&(e.clone(), p.clone()));
            due.push((e, format!("{FIRED}{}", &p[ARMED.len()..]), f64::from_bits(a)));
        }
        due
    }
    /// The classes that have a scheduled definition: their stored entities load at the start, so every one is armed from its text.
    pub fn scheduled_classes(&self) -> std::collections::HashSet<String> { self.getters.iter().filter(|g| g.plan.is_some()).map(|g| g.cls.clone()).collect() }
    /// The second the next armed definition is due, if any (the loop may sleep until then).
    pub fn next_wake(&self) -> Option<f64> { self.timers.first().map(|t| f64::from_bits(t.0)) }

    /// A write of `fired_<k>` on an entity that has the planner `armed_<k>`: the definition runs. -> its planner's property and plan.
    fn fire_of(&self, core: &Core, w: &Write) -> Option<(String, Plan)> {
        let k = w.prop.strip_prefix(FIRED)?;
        w.new.as_f64()?;
        let pp = format!("{ARMED}{k}");
        self.getters_of(core, &w.eid).into_iter().map(|gi| &self.getters[gi]).find(|g| g.prop == pp).and_then(|g| g.plan.clone()).map(|p| (pp, p))
    }

    /// A write changed (eid, prop): every getter instance that read it, or that asked `referencing(_, prop)`, is dirty.
    fn mark(&mut self, eid: &str, prop: &str) {
        self.mark_key(&(eid.to_string(), prop.to_string()));
        if self.time_read { self.mark_key(&(eid.to_string(), format!("{}{prop}", crate::vm::PROP_TIME))); }   // what read WHEN the property changed
    }

    fn mark_key(&mut self, k: &(String, String)) { self.mark_key_with(k, true) }

    /// What lists a class (`instances('Msg')`) recalculates when an entity gains or loses that class (#1143). The classes come named from the entity's class list (`parents`: `cls:msg`, lower-cased), the keys the readers hold are
    /// as the reader wrote the class, so they are matched without case: one pass over the class reads for the whole list.
    fn mark_class_reads_named(&mut self, names: &[String]) {
        if names.is_empty() { return; }
        let hit: Vec<String> = self.deps.keys().filter(|k| k.0 == crate::vm::CLASS_READ && names.iter().any(|c| c.eq_ignore_ascii_case(&k.1))).map(|k| k.1.clone()).collect();
        for c in hit { self.mark_key(&(crate::vm::CLASS_READ.to_string(), c)); }
    }

    /// A birth, an arrival or a removal changes what lists EVERY class of the entity: the class its eid names and the kinds in its `parents` (a `Chat:...` entity built as `ChatMessage(...)` is listed by `instances('ChatMessage')`).
    fn mark_class_reads_of(&mut self, cls: &str, parents: Option<&J>) {
        self.mark_key(&(crate::vm::CLASS_READ.to_string(), cls.to_string()));
        if let Some(p) = parents { let names = crate::vm::parent_names(p); self.mark_class_reads_named(&names); }
    }

    /// A LOAD marks what it loaded so the loaded readers recompute, but it is not a change: it wakes no sleeper (`wake` false). Waking on a load would load every sleeper that read what was loaded, and those would wake theirs: an avalanche.
    fn mark_key_with(&mut self, k: &(String, String), wake: bool) {
        self.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).invalidate(k);   // what a cached lazy getter kept of this cell is dropped (nothing is recomputed)
        if let Some(s) = self.deps.get(k) {
            let hit: Vec<(String, usize)> = s.iter().cloned().collect();
            for (e, gi) in hit {
                self.dirty.insert((self.glevel[gi], e, gi));
            }
        }
        // WHO WAKES THE SLEEPERS: a RESULT arriving (`request_result`, `run_result`, ...: what an effect hands back) and the changes that chain causes. A write of a setting, a banner or the clock wakes nobody: a seat that
        // woke every evicted entity that ever read the thing written would load its whole history again (Memo, 2026-11-29: 635 messages back in memory, on a machine that was swapping)
        if wake && (k.1.ends_with("_result") || self.wake_chain) {
            if let Some(s) = self.sleeping.get(k) { for e in s { self.woken.insert(e.clone()); } }
        }
    }

    /// The sleepers a change woke (`sleeping`): each is loaded (unless it came back already) and its getters recomputed; a getter whose value is not what it was when the entity left fires its setters (`emit_getter`), the others stay quiet.
    fn wake_sleepers(&mut self, core: &mut Core, now: f64) {
        if !self.woken.is_empty() { self.wake_chain = true; }
        for e in std::mem::take(&mut self.woken) {
            for k in self.sleep_keys.remove(&e).unwrap_or_default() {
                if let Some(s) = self.sleeping.get_mut(&k) { s.remove(&e); if s.is_empty() { self.sleeping.remove(&k); } }
            }
            if !core.docs.contains_key(&e) { self.ensure(core, &e, now); }
            if core.docs.contains_key(&e) {
                for gi in self.getters_of(core, &e) { self.dirty.insert((self.glevel[gi], e.clone(), gi)); }
            }
        }
    }

    /// `prop` went from `old` to `new` somewhere: the getters that asked `referencing(t, prop)` for a target t
    /// that was added or removed recalculate (only those: not every getter that ever referenced `prop`).
    fn mark_refs(&mut self, prop: &str, old: &J, new: &J) {
        let (o, n) = (crate::vm::Core::targets(old), crate::vm::Core::targets(new));
        let mut ts: Vec<String> = o.iter().filter(|t| !n.contains(t)).chain(n.iter().filter(|t| !o.contains(t))).cloned().collect();
        ts.sort(); ts.dedup();
        for t in ts { self.mark_key(&(crate::vm::REFS.to_string(), format!("{}\u{0}{}", prop, t))); }
    }

    /// A birth: its own getters compute silently (stored, no setter runs), as at a rebuild. An entity made in parts (a
    /// plan written entity by entity) must not fire on a half-made state. What references it recalculates live.
    fn birth(&mut self, core: &mut Core, e: &str, now: f64, seq: &mut i64) {
        self.known.insert(e.to_string());
        self.mark(e, crate::vm::BORN_BY);   // what read its cause while it was not there reads it now
        if let Some((c, p)) = core.docs.get(e).map(|d| (d.cls.clone(), d.props.get("parents").cloned())) { self.mark_class_reads_of(&c, p.as_ref()); }
        for gi in self.getters_of(core, e) {
            let v = self.compute(core, None, e, gi, now, seq); self.flush_late(); let Some(v) = v else { continue };
            let prop = self.getters[gi].prop.clone();
            if core.docs.get(e).and_then(|d| d.props.get(&prop)) == Some(&v) { continue; }
            *seq += 1;
            let w = Write { eid: e.to_string(), prop: prop.clone(), new: v, old: J::Null, writer: "field:rebuild".into(), chain: json!({}), seq: *seq };
            self.out.push(json!({"eid": w.eid, "prop": w.prop, "new": w.new, "writer": w.writer}));
            core.hear(w, None, now);
        }
        let props: Vec<(String, J)> = core.docs.get(e).map(|d| d.props.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        for (p, v) in props { self.mark(e, &p); self.mark_refs(&p, &J::Null, &v); }
    }

    /// First contact without a rebuild (an engine that started on a live field): every getter computes once to
    /// learn its inputs, and each whose value differs from the stored one is dirty, so this round writes it live.
    fn prime(&mut self, core: &mut Core, now: f64, seq: &mut i64) {
        self.primed = true;
        self.known = core.docs.keys().cloned().collect();
        let all: Vec<usize> = (0..self.getters.len()).collect();
        self.prime_getters(core, &all, now, seq);
    }

    /// Compute `only` (getter indices) for the entities that exist, silently; a value that differs from the stored one is dirty, so this round writes it live.
    fn prime_getters(&mut self, core: &mut Core, only: &[usize], now: f64, seq: &mut i64) {
        let mut order: Vec<usize> = only.to_vec();
        order.sort_by_key(|&i| self.glevel[i]);
        for gi in order {
            let cls = self.getters[gi].cls.clone();
            let prop = self.getters[gi].prop.clone();
            let mut es: Vec<String> = of_kind(core, &cls);
            es.sort();
            for e in es {
                if !self.is_node(core, &e, gi) { continue; }
                let v = self.compute(core, None, &e, gi, now, seq); self.flush_late(); let Some(v) = v else { continue };
                if core.docs.get(&e).and_then(|d| d.props.get(&prop)) != Some(&v) { self.dirty.insert((self.glevel[gi], e, gi)); }
            }
        }
        let keys: std::collections::HashSet<String> = only.iter().map(|&i| self.getters[i].prop.clone()).collect();
        self.reconcile_keys(core, &keys, seq, now);
        self.flush_late();
    }

    /// Start-up (a rebuild, #994 decisions): compute every getter of every entity, lower levels first, and keep the
    /// values. They are written (the host stores them), but no setter runs: a rebuild runs no effects.
    pub fn rebuild(&mut self, core: &mut Core, now: f64, seq: &mut i64) {
        self.rebuilding = true;
        self.rebuild_all(core, now, seq);
        self.rebuilding = false;
    }
    fn rebuild_all(&mut self, core: &mut Core, now: f64, seq: &mut i64) {
        self.primed = true;
        self.known = core.docs.keys().cloned().collect();
        let mut order: Vec<usize> = (0..self.getters.len()).collect();
        order.sort_by_key(|&i| self.glevel[i]);
        // A getter that reads the same getter on ANOTHER entity (a tree's depth through its children) cannot be ordered by class level:
        // the parent may be computed before its children. So the pass repeats until nothing changes (bounded: a chain of references
        // longer than REBUILD_PASSES settles in the live rounds that follow, since each change marks its readers dirty).
        // Pass 0 computes every getter once. A later pass computes ONLY the getters whose inputs a write of the previous pass changed (the
        // dependency table the computing learns: `mark` queues them in `dirty`): a getter that read nothing that moved is not evaluated again.
        self.dirty.clear();
        for pass in 0..REBUILD_PASSES {
            let mut work: Vec<(usize, String)> = vec![];
            if pass == 0 {
                for &gi in &order {
                    let mut es: Vec<String> = of_kind(core, &self.getters[gi].cls);
                    es.sort();
                    work.extend(es.into_iter().map(|e| (gi, e)));
                }
            } else {
                work = std::mem::take(&mut self.dirty).into_iter().map(|(_, e, gi)| (gi, e)).collect();   // lowest level first, then id order
            }
            if work.is_empty() { break; }
            for (gi, e) in work {
                if !self.is_node(core, &e, gi) { continue; }
                let v = self.compute(core, None, &e, gi, now, seq); self.flush_late(); let Some(v) = v else { continue };
                let prop = self.getters[gi].prop.clone();
                let was = core.docs.get(&e).and_then(|d| d.props.get(&prop)).cloned();
                if was.as_ref() == Some(&v) || (v.is_null() && was.is_none()) { continue; }
                *seq += 1;
                let w = Write { eid: e.clone(), prop: prop.clone(), new: v, old: J::Null, writer: "field:rebuild".into(), chain: json!({}), seq: *seq };
                if pass == 0 || !self.out.iter().rev().take(64).any(|o| o["eid"] == json!(w.eid) && o["prop"] == json!(w.prop) && o["new"] == w.new) {
                    self.out.push(json!({"eid": w.eid, "prop": w.prop, "new": w.new, "writer": w.writer}));
                }
                let newv = w.new.clone();
                core.hear(w, None, now);
                self.mark(&e, &prop);
                self.mark_refs(&prop, &was.unwrap_or(J::Null), &newv);
            }
        }
        self.dirty.clear();
        self.reconcile_all(core, seq, now);
        self.flush_late();
        self.dirty.clear();
    }

    /// The host replaced a known entity's state without writes (a reload): every field that changed counts as
    /// written for the getters, so a missed write is still picked up at the next round.
    pub fn reloaded(&mut self, eid: &str, old: &serde_json::Map<String, J>, new: &serde_json::Map<String, J>) {
        if !self.known.contains(eid) { return; }
        let keys: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        for k in keys {
            if old.get(k) != new.get(k) {
                self.mark(eid, k);
                self.mark_refs(k, old.get(k).unwrap_or(&J::Null), new.get(k).unwrap_or(&J::Null));
            }
        }
    }

    /// Recompute every getter of this entity in the next round (a banner build asks its store reads again: a getter over
    /// constants is never dirty on its own).
    pub fn refresh(&mut self, core: &mut Core, host: &dyn Host, eid: &str, now: f64, seq: &mut i64) {
        for gi in self.getters_of(core, eid) { self.dirty.insert((self.glevel[gi], eid.to_string(), gi)); }
        self.settle(core, host, now, seq);
    }
    /// A round with no outside write (new entities registered, dirty getters settled).
    pub fn settle(&mut self, core: &mut Core, host: &dyn Host, now: f64, seq: &mut i64) {
        self.new_round();
        self.run(core, host, VecDeque::new(), now, seq);
    }

    /// A new entity (born while live): its getters compute, and whatever counts it by reference recalculates.
    pub fn born(&mut self, core: &mut Core, host: &dyn Host, eid: &str, now: f64, seq: &mut i64) {
        for gi in self.getters_of(core, eid) { self.dirty.insert((self.glevel[gi], eid.to_string(), gi)); }
        let props: Vec<String> = core.docs.get(eid).map(|e| e.props.keys().cloned().collect()).unwrap_or_default();
        for p in props { self.mark(eid, &p); }
        self.new_round();
        self.run(core, host, VecDeque::new(), now, seq);
    }

    /// Row 4: a dial was written -> its guard setter (a bad value goes back to the last accepted one). The recall
    /// PIPELINE is the builtin `recall(ask)` (src/recall.rs); the engine keeps these dials.
    fn recall_on(&mut self, core: &mut Core, work: &mut VecDeque<Write>, w: &Write, seq: &mut i64, now: f64) {
        if w.eid != crate::recall::DIALS { return; }
        if !crate::recall::guard(&w.prop, &w.new) {
            let back = self.accepted.get(&w.prop).cloned().or_else(|| crate::recall::defaults().get(&w.prop).cloned());
            if let Some(b) = back { self.emit_unchecked(core, work, &w.eid, &w.prop, b, "recall-guard", seq, now); }
            return;
        }
        self.accepted.insert(w.prop.clone(), w.new.clone());
    }

    /// Row 5: a Method's `invoke` was written -> the verdict (refusal receipt / effect), then the slot is consumed.
    fn adapters_on(&mut self, core: &mut Core, work: &mut VecDeque<Write>, w: &Write, seq: &mut i64, now: f64) {
        use crate::adapters::{decide, receipt, Verdict};
        if w.prop != "invoke" || !crate::adapters::is_method(core, &w.eid) || !w.new.is_object() || w.new.get("request").is_none() { return; }
        let name = crate::adapters::method_name(core, &w.eid);
        let (obj, call) = (w.new["object"].as_str().unwrap_or("").to_string(), w.new["call"].as_str().unwrap_or("").to_string());
        match decide(name.as_deref(), &w.new) {
            Verdict::Nothing => {}
            Verdict::Refuse { clear, rid, head } => {
                if clear && core.docs.get(&obj).and_then(|e| e.props.get(&call)).map(|v| *v != json!("") && !v.is_null()).unwrap_or(false) {
                    self.emit(core, work, &obj, &call, json!(""), "call-clear", seq, now);
                }
                if core.docs.contains_key(&obj) { for (p, v) in receipt(&call, &rid, 2, &head, None) { self.emit(core, work, &obj, &p, v, "call-receipt", seq, now); } }
            }
            Verdict::Run { object, method, call, rid, args } => {
                self.method_calls.push(json!({"eid": w.eid, "object": object, "method": method, "call": call, "id": rid, "args": args}));
            }
        }
        if core.docs.get(&w.eid).and_then(|e| e.props.get("invoke")) == Some(&w.new) {
            self.emit_unchecked(core, work, &w.eid, "invoke", json!(""), "call-consumed", seq, now);   // own name: the invoke setter consumes its slot (rule 6)
        }
    }

    /// Row 6: a write teaches and scores the learner, then fires the candidates on its prop; a live one writes the real path.
    fn learn_on(&mut self, core: &mut Core, host: &dyn Host, work: &mut VecDeque<Write>, w: &Write, seq: &mut i64, now: f64) {
        let Some(mut l) = self.learn.take() else { return };
        l.observe(core, w, now);
        let live = l.fire(core, host, w, now);
        self.learn = Some(l);
        for (e, p, v, c) in live { if core.docs.contains_key(&e) { self.emit(core, work, &e, &p, v, &format!("learn:{}", c), seq, now); } }
    }

    /// Row 5: the host's receipt for a run call (its rc, head, result), written on the object with the request's id.
    pub fn deliver(&mut self, core: &mut Core, object: &str, call: &str, rid: &str, rc: i64, head: &str, result: Option<J>, now: f64, seq: &mut i64) {
        if !core.docs.contains_key(object) { return; }
        let mut work = VecDeque::new();
        for (p, v) in crate::adapters::receipt(call, rid, rc, head, result) { self.emit(core, &mut work, object, &p, v, "call-receipt", seq, now); }
    }

    /// A setter-chain write: refused at a revisit of (entity, prop) in this round (rule 8).
    fn emit(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, prop: &str, new: J, writer: &str, seq: &mut i64, now: f64) {
        self.emit_as(core, work, eid, prop, new, writer, seq, now, true)
    }

    /// A getter's recalculated value, the recall guard's put-back, or an own-name store: not a setter chain, so no
    /// loop check (rule 8: getters recalculate, they are never refused).
    /// A getter's value, written. The first one an entity gets after it was LOADED from the store is not a change (a stored row held it, so a load never differed): it is kept and its readers
    /// recompute, but no setter hears it. Any other value is a write the setters hear.
    fn emit_getter(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, prop: &str, new: J, seq: &mut i64, now: f64) {
        // THE SIGNAL (docs/field-as-derivation.md): an UNCOVERED getter's new value is a signal for the reactive loop. Triggered
        // eval: this round just recomputed it (nothing force-evaluates). A birth (no old value) and a change both signal; an
        // equal recompute does not.
        {
            let cls = core.docs.get(eid).map(|e| e.cls.clone()).unwrap_or_default();
            if self.uncovered.read().unwrap_or_else(|e| e.into_inner()).contains(&(cls.clone(), prop.to_string())) {
                let old = core.docs.get(eid).and_then(|d| d.props.get(prop));
                if old != Some(&new) {
                    self.sink_seq += 1;
                    let row = json!({"seq": self.sink_seq, "eid": eid, "cls": cls, "prop": prop, "value": new.clone(), "by": self.round_by});
                    self.sink_log.push_back(row);
                    if self.sink_log.len() > 4096 { self.sink_log.pop_front(); }
                }
            }
        }
        let writer = format!("getter:{}", prop);
        // the remembered value is used up only by a CHANGE: an equal recompute (the inputs are not all back yet) leaves it, so the change that comes later in the same run still fires
        let skey = (eid.to_string(), prop.to_string());
        let changed_while_away = self.sleep_old.get(&skey).map_or(false, |old| *old != new);
        if changed_while_away { self.sleep_old.remove(&skey); }
        if !changed_while_away && self.quiet_load.contains(eid) && core.docs.get(eid).map_or(false, |d| !d.props.contains_key(prop)) {
            // an `on-load` setter on the property hears this first value (and only it: the writer says it is a load's)
            if core.docs.get(eid).map_or(false, |d| self.setters.iter().any(|s| s.on_load && s.prop == prop && (d.cls == s.cls || d.props.get("parents").and_then(|p| p.as_array()).map_or(false, |a| a.iter().any(|x| x.as_str() == Some(&format!("cls:{}", s.cls))))))) {
                self.emit_as(core, work, eid, prop, new, &format!("{writer}:load"), seq, now, false);
                return;
            }
            let mut tmp = VecDeque::new();
            self.emit_as(core, &mut tmp, eid, prop, new.clone(), &writer, seq, now, false);
            self.mark(eid, prop);
            self.mark_refs(prop, &J::Null, &new);
            return;
        }
        self.emit_unchecked(core, work, eid, prop, new, &writer, seq, now);
    }

    fn emit_unchecked(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, prop: &str, new: J, writer: &str, seq: &mut i64, now: f64) {
        self.emit_as(core, work, eid, prop, new, writer, seq, now, false)
    }

    /// A receipt that a setter wrote nothing (an error in a condition): recorded, and written as `refused` on the
    /// entity. Not queued: it triggers nothing.
    /// the refusal of a write whose value is not of the property's declared type (`PROP Class.name: type`), None when it fits, is a clear, or the property has no declaration
    /// whether any class declares a type for a property of this name (a cheap test before an entity is looked up)
    pub fn declares_prop(&self, prop: &str) -> bool { self.props.read().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.prop == prop) }
    pub fn prop_type_error(&self, core: &Core, eid: &str, prop: &str, new: &J) -> Option<String> {
        if new.is_null() { return None; }
        let ps = self.props.read().unwrap_or_else(|e| e.into_inner());
        let cl = core.docs.get(eid)?.class_names();
        let p = ps.iter().find(|p| p.prop == prop && cl.iter().any(|c| c.eq_ignore_ascii_case(&p.cls)) && !value_fits(&p.ty, new, core))?;
        if let crate::syntax::VerbType::Ref(t) = &p.ty { if let Some(why) = ref_refusal(t, new, core) { return Some(format!("{eid}.{prop} is a {}: {why}; it was refused", p.ty.name())); } }
        Some(format!("{eid}.{prop} is {} {}: {} was refused", if matches!(p.ty, crate::syntax::VerbType::Class(_)) { "an existing" } else { "a" }, p.ty.name(), new))
    }
    /// the refusal of a write to a property that NO class of the list declares (no `PROP`, no getter, no setter on a class of it, the root `Entity` included), None when it is
    /// declared. The engine's own properties are never refused (the engine vocabulary `host::ENGINE_VOCAB`, the VM-provided ones).
    pub fn undeclared_in(&self, cl: &[String], eid: &str, prop: &str, val: &J) -> Option<String> {
        if matches!(prop, "parents" | "refused" | "outbox" | "due" | "retire" | "failed") || self.engine_props.contains(prop) || crate::vm::vm_provided(prop).is_some() || prop == crate::vm::VECTOR_PROP { return None; }
        // the classes the engine itself makes and writes (a link's `Vm` and `LinkWrite`, a `Peer`, the counters `Stats` and `Activity`, a loaded `Pack`, the `Environment`): it declares them
        if cl.iter().any(|c| matches!(c.as_str(), "Vm" | "LinkWrite" | "Peer" | "Stats" | "Activity" | "Pack" | "Environment")) { return None; }
        // the effects the engine runs (`drivers::VERBS`: `Http.listen`, `Request.respond`, ...) and the slot of an adapter method (`Method.invoke`) are the engine's own
        if prop == "invoke" && cl.iter().any(|c| c == "Method") { return None; }
        #[cfg(feature = "store")]
        if crate::drivers::VERBS.iter().any(|(c, v)| *v == prop && cl.iter().any(|x| x == c)) { return None; }
        let hit = |c: &str| c.eq_ignore_ascii_case("Entity") || cl.iter().any(|x| x.eq_ignore_ascii_case(c));
        if self.props.read().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.prop == prop && hit(&p.cls)) { return None; }
        if self.getters.iter().any(|g| g.prop == prop && hit(&g.cls)) { return None; }
        if self.setters.iter().any(|s| s.prop == prop && hit(&s.cls)) { return None; }
        Some(format!("refused: {eid}.{prop} is declared by no class of the entity ({}): write a property it declares (a PROP, a getter or a setter)", cl.join(", ")))
    }
    /// `undeclared_in` for a loaded entity (None when it is not loaded)
    pub fn undeclared_error(&self, core: &Core, eid: &str, prop: &str, val: &J) -> Option<String> {
        let cl = core.docs.get(eid)?.class_names();
        self.undeclared_in(&cl, eid, prop, val)
    }
    fn receipt(&mut self, core: &mut Core, eid: &str, writer: &str, reason: String, refused: J, seq: &mut i64, now: f64) {
        self.last = Some(Err(reason.clone()));
        self.refusals.push(json!({"eid": eid, "prop": "", "refused": refused, "writer": writer, "reason": reason}));
        if !writer.starts_with("getter:") { self.receipt_n += 1; }   // a getter's failure (`the value is null`) is the getter's, not a refusal of the setter run that made its entity
        self.refused_by.insert(eid.to_string(), (writer.to_string(), reason.clone()));
        *seq += 1;
        let r = Write { eid: eid.into(), prop: "refused".into(), new: json!(reason), old: J::Null, writer: "field:setter-error".into(), chain: json!({}), seq: *seq };
        let o = json!({"eid": r.eid, "prop": r.prop, "new": r.new, "writer": r.writer});
        if let Some(u) = self.undo.as_mut() { u.receipts.push(o.clone()); }
        self.out.push(o);
        core.hear(r, None, now);
    }

    /// `outbox` of the writer `eid` moves by `by` (a write sent: +1; the owner's answer, or its leaving: -1): a derived write, as `refused` is, that wakes what reads it.
    pub fn outbox_move(&mut self, core: &mut Core, eid: &str, by: i64, seq: &mut i64, now: f64) {
        if !core.docs.contains_key(eid) { return }
        let n = { let n = self.outbox.entry(eid.to_string()).or_insert(0); *n = (*n + by).max(0); *n };
        *seq += 1;
        let r = Write { eid: eid.into(), prop: "outbox".into(), new: json!(n), old: J::Null, writer: "field:setter-error".into(), chain: json!({}), seq: *seq };
        self.out.push(json!({"eid": r.eid, "prop": r.prop, "new": r.new, "writer": r.writer}));
        core.hear(r, None, now);
        self.mark(eid, "outbox");
    }

    /// A write from outside the engine that the host refuses (a `v` that is not a list of numbers, the wrong dimension): the receipt on the entity, as a setter's refusal.
    pub fn refuse_outside(&mut self, core: &mut Core, eid: &str, reason: String, now: f64, seq: &mut i64) {
        if core.docs.contains_key(eid) { self.receipt(core, eid, "door", reason, J::Null, seq, now); self.mark(eid, "refused"); }   // what reads `refused` is computed again
    }

    /// Is `prop` one of the verbs the drivers run (drivers::VERBS) on this entity's class?
    pub fn is_driver_verb(core: &Core, eid: &str, prop: &str) -> bool {
        #[cfg(feature = "store")]
        { return core.docs.get(eid).map_or(false, |e| crate::drivers::VERBS.iter().any(|(c, v)| *c == e.cls && *v == prop)); }
        #[cfg(not(feature = "store"))]
        { let _ = (core, eid, prop); false }
    }

    fn emit_as(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, prop: &str, new: J, writer: &str, seq: &mut i64, now: f64, check: bool) {
        if core.is_def(eid) { return; }   // a definition exposed as an entity (#1143) is a view: nothing is written to it
        // a MAPPED class's `v` goes to the native vector store: the write carries its COMPACT form (what the journal keeps); a refused one leaves a receipt on the entity
        let new = if prop == crate::vm::VECTOR_PROP && core.docs.get(eid).map_or(false, |e| core.is_mapped(&e.cls)) {
            match core.vector_in(eid, &new) {
                Ok(Some(c)) => c,
                Ok(None) => return,   // the same f16 values: nothing changes, nothing wakes (early cutoff)
                Err(why) => { self.receipt(core, eid, writer, why, J::Null, seq, now); return; }
            }
        } else { new };
        if core.docs.get(eid).map(|e| e.props.get(prop) == Some(&new)).unwrap_or(false) { return; }   // idempotent
        // a declared property type (`PROP Class.name: type`, docs/cliffvm.md in membrane): a value of another type is refused with a receipt; a clear is always allowed
        if let Some(why) = self.prop_type_error(core, eid, prop, &new) { self.receipt(core, eid, writer, why, new, seq, now); return; }
        if !new.is_null() && !writer.starts_with("driver:") { if let Some(why) = self.undeclared_error(core, eid, prop, &new) { self.receipt(core, eid, writer, why, new, seq, now); return; } }
        // a driver verb (`Request.send`, `Store.run`, ...) is a COMMAND, not a state: each write of it is one effect, run in write order, and the slot is consumed
        // at once. The loop check guards state that could cycle inside a cascade; two commands in one cascade (two producers sending to one stream) are both run.
        let check = check && !Self::is_driver_verb(core, eid, prop);
        if check && !self.visited.insert((eid.to_string(), prop.to_string())) {
            // revisit in this round: refuse BEFORE applying
            let reason = format!("loop: ({}, {}) already written this round by the field; refused {} by {}. There is one write per property in a round: compute the final value first and write it once, or write the second value in a later call", eid, prop, new, writer);
            self.refusals.push(json!({"eid": eid, "prop": prop, "refused": new, "writer": writer, "reason": reason}));
            *seq += 1;
            let r = Write { eid: eid.into(), prop: "refused".into(), new: json!(reason), old: J::Null, writer: "field:loop-refused".into(), chain: json!({}), seq: *seq };
            self.out.push(json!({"eid": r.eid, "prop": r.prop, "new": r.new, "writer": r.writer}));
            core.hear(r, None, now);   // a receipt, not queued: it triggers nothing
            return;
        }
        *seq += 1;
        self.writes += 1;
        let old = core.docs.get(eid).and_then(|e| e.props.get(prop).cloned()).unwrap_or(J::Null);
        let w = Write { eid: eid.into(), prop: prop.into(), new, old, writer: format!("field:{}", writer), chain: json!({}), seq: *seq };
        let mut o = json!({"eid": w.eid, "prop": w.prop, "new": w.new, "writer": w.writer});
        if self.from_virtual(core, eid) { o["virt"] = json!(true); }
        self.out.push(o);
        if !writer.starts_with("getter:") && writer != "error" && !core.docs.get(eid).map_or(false, |e| self.storage_of(&e.cls) == Storage::Virtual) {
            core.changes.push_back(json!({"seq": w.seq, "eid": w.eid, "prop": w.prop, "new": w.new, "by": writer}));
            while core.changes.len() > 4096 { core.changes.pop_front(); }
        }
        core.hear(w.clone(), None, now);
        if let Some(u) = self.undo.as_mut() { u.writes.push((w.eid.clone(), w.prop.clone(), w.old.clone(), check)); }
        if let Some(r) = self.rec_writes.as_mut() { r.push((w.eid.clone(), w.prop.clone())); }
        if self.getter_threads > 1 { self.commit_log.push((w.eid.clone(), w.prop.clone())); }
        if self.record_setters { self.depth_of.insert(w.seq, self.cur_depth + 1); }
        work.push_back(w);
    }

    /// The getter: every Task/Wait's open_blockers, recomputed when a blocker's status moved.
    /// The open-blockers getter, recalculated for what a blocker's status write can change: the tasks and waits it
    /// blocks (its `blocks`). Each is counted from the whole field, so a missed write is still picked up.
    fn recount(&mut self, core: &mut Core, work: &mut VecDeque<Write>, blocker: &str, seq: &mut i64, now: f64) {
        let mut targets: Vec<String> = core.docs.get(blocker).and_then(|e| e.props.get("blocks")).and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        targets.retain(|t| core.docs.get(t).map(|e| e.cls == "Task" || e.cls == "Wait").unwrap_or(false));
        targets.sort(); targets.dedup();
        let mut blockers: Vec<String> = core.docs.iter().filter(|(_, e)| BLOCKER_CLASSES.contains(&e.cls.as_str())).map(|(k, _)| k.clone()).collect();
        blockers.sort();
        for t in targets {
            let mut n = 0i64;
            for b in &blockers {
                if let Ok(J::Bool(true)) = core.eval_json(OPEN_BLOCKERS_FILTER, &[("t", &t), ("b", b)], &[]) { n += 1; }
            }
            // an entity with no stored count and no open blocker stays as it is
            if core.docs.get(&t).map(|e| e.props.get("open_blockers").is_none()).unwrap_or(false) && n == 0 { continue; }
            self.emit_unchecked(core, work, &t, "open_blockers", json!(n), "open_blockers", seq, now);
        }
    }

    /// React to one write (already applied to the mirror): getters, then the on-setters, until quiet.
    /// An entity leaves (a page element taken out of the DOM): it is gone from the mirror, and what read it or
    /// referenced it recalculates, live, as after a write of each of its fields to nothing.
    pub fn remove(&mut self, core: &mut Core, host: &dyn Host, eid: &str, now: f64, seq: &mut i64) {
        self.remove_many(core, host, &[eid.to_string()], now, seq);
    }

    /// Remove many entities in ONE round with ONE pass over each bookkeeping table (the same forgetting as `remove`, per entity; the way `unload_many` does it). `remove`
    /// retained over the whole of `dirty`, `reads` and `deps` and ran a round for each entity: a batch of N cost N passes and N rounds (measured 2026-11-15 on a seat whose
    /// collector took ~670 entities at once: the removes were all of the profile and the seat did not answer). Here the passes are one, whatever N; what read any of them
    /// recalculates once, after all have left (a getter reads the end state, as it did after the last of the separate rounds).
    pub fn remove_many(&mut self, core: &mut Core, host: &dyn Host, eids: &[String], now: f64, seq: &mut i64) {
        crate::span!("remove");
        if self.forget(core, eids, now, seq) { self.new_round(); self.run(core, host, VecDeque::new(), now, seq); }
    }

    /// The entities leave the mirror and everything the field remembers of them; what read them is marked to recompute. False when none of them was there.
    fn forget(&mut self, core: &mut Core, eids: &[String], now: f64, seq: &mut i64) -> bool {
        crate::gauge!("deps", self.deps.len());
        crate::gauge!("reads", self.reads.len());
        crate::gauge!("dirty", self.dirty.len());
        let mut gone: Vec<(&str, serde_json::Map<String, J>)> = vec![];
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for eid in eids {
            if !seen.insert(eid.as_str()) { continue; }
            let Some(old) = core.docs.get(eid.as_str()).map(|e| e.props.clone()) else { continue };
            if let Some((c, p)) = core.docs.get(eid.as_str()).map(|d| (d.cls.clone(), d.props.get("parents").cloned())) { self.mark_class_reads_of(&c, p.as_ref()); self.mark_key(&(crate::vm::VECTORS_READ.to_string(), c)); }
            *seq += 1;
            core.hear(Write { eid: eid.as_str().into(), prop: String::new(), new: J::Null, old: J::Null, writer: "remove".into(),
                              chain: json!({}), seq: *seq }, None, now);
            self.known.remove(eid.as_str());
            gone.push((eid.as_str(), old));
        }
        if gone.is_empty() { return false; }
        let names: std::collections::HashSet<&str> = gone.iter().map(|(e, _)| *e).collect();
        if !self.armed.is_empty() { self.armed.retain(|(e, _), _| !names.contains(e.as_str())); self.timers.retain(|(_, e, _)| !names.contains(e.as_str())); }
        self.dirty.retain(|(_, e, _)| !names.contains(e.as_str()));
        // what its getters read is forgotten with it: a reload under another class must not run the old class's getters
        // `deps[k]` holds a reader exactly when `reads[reader]` holds `k`: the reader's own record names the sets to leave, so no pass over all of `deps`
        for name in &names {
            self.layer_of.remove(*name);
            if let Some(gs) = self.reads.remove(*name) {
                for (gi, ks) in gs {
                    let key = ((*name).to_string(), gi);
                    for k in ks {
                        if core.own_ns.is_some() && core.is_foreign(&k.0) { self.link.dirty = true; }
                        if let Some(s) = self.deps.get_mut(&k) { s.remove(&key); if s.is_empty() { self.deps.remove(&k); } }
                    }
                }
            }
        }
        for (eid, old) in &gone { for (p, v) in old { self.mark(eid, p); self.mark_refs(p, v, &J::Null); } }
        self.dirty.retain(|(_, e, _)| !names.contains(e.as_str()));
        true
    }

    /// Take a loaded entity out of the engine (`Core::unload`) and forget what the field remembers of it: its place among the known, its dirty getters, what its own getters
    /// read, its layer notes. What OTHER entities' getters read of it stays: their cached values stand (an unload changes no value), and when one recomputes and reads it,
    /// the read loads it again (`Core::fault_now`); when it loads, the readers of its fields recompute as they do for any arrival (`complete_arrivals`).
    pub fn unload(&mut self, core: &mut Core, eid: &str) -> bool {
        if !core.unload(eid) { return false; }
        self.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).forget_entity(eid);
        self.known.remove(eid);
        self.dirty.retain(|(_, e, _)| e != eid);
        if let Some(gs) = self.reads.remove(eid) {
            for (gi, ks) in gs {
                let key = (eid.to_string(), gi);
                for k in ks {
                    if core.own_ns.is_some() && core.is_foreign(&k.0) { self.link.dirty = true; }
                    if let Some(s) = self.deps.get_mut(&k) { s.remove(&key); if s.is_empty() { self.deps.remove(&k); } }
                }
            }
        }
        self.layer_of.remove(eid);
        true
    }

    /// Unload many entities with O(evicted) bookkeeping updates (`reads` and `layer_of` indexed by entity, `deps` updated directly from `reads`,
    /// `lazy.cache` dropped in one pass): no full scans of `deps`, `reads`, `dirty` or `layer_of` per batch.
    pub fn unload_many(&mut self, core: &mut Core, eids: &[String]) {
        // an entity whose getters are still waiting to be computed does not leave yet: it has read nothing, so nothing could keep it subscribed (it leaves in a later pass, once it has computed)
        let pending: std::collections::HashSet<&str> = self.dirty.iter().map(|(_, e, _)| e.as_str()).collect();
        let eids: Vec<String> = eids.iter().filter(|e| !pending.contains(e.as_str())).cloned().collect();
        let eids = &eids[..];
        // an evicted reader stays subscribed to what its getters read: a change of an input wakes the reader; the value of a getter that has a setter is remembered, and it fires only if its value changed while the entity was away
        let leaving: std::collections::HashSet<&str> = eids.iter().filter(|e| core.docs.contains_key(e.as_str())).map(|e| e.as_str()).collect();
        let setter_props: std::collections::HashSet<&str> = self.setters.iter().map(|st| st.prop.as_str()).collect();
        let mut keep: Vec<(String, String, Vec<(String, String)>, Option<J>)> = Vec::new();
        for &e in &leaving {
            let Some(gs) = self.reads.get(e) else { continue };
            for (&gi, keys) in gs {
                let p = self.getters[gi].prop.clone();
                let v = if setter_props.contains(p.as_str()) { Some(core.docs.get(e).and_then(|d| d.props.get(&p)).cloned().unwrap_or(J::Null)) } else { None };
                keep.push((e.to_string(), p, keys.clone(), v));
            }
        }
        let gone: std::collections::HashSet<&str> = eids.iter().filter(|e| core.unload(e)).map(|e| e.as_str()).collect();
        if gone.is_empty() { return; }
        self.lazy.cache.lock().unwrap_or_else(|e| e.into_inner()).forget_entities(&gone);
        for e in &gone {
            self.known.remove(*e);
            self.layer_of.remove(*e);
            if let Some(gs) = self.reads.remove(*e) {
                for (gi, ks) in gs {
                    let key = ((*e).to_string(), gi);
                    for k in ks {
                        if core.own_ns.is_some() && core.is_foreign(&k.0) { self.link.dirty = true; }
                        if let Some(s) = self.deps.get_mut(&k) { s.remove(&key); if s.is_empty() { self.deps.remove(&k); } }
                    }
                }
            }
        }
        for (e, p, keys, v) in keep {
            if !gone.contains(e.as_str()) { continue; }
            if let Some(v) = v { self.sleep_old.insert((e.clone(), p), v); }
            for k in keys {
                self.sleeping.entry(k.clone()).or_default().insert(e.clone());
                let sk = self.sleep_keys.entry(e.clone()).or_default();
                if !sk.contains(&k) { sk.push(k); }
            }
        }
    }

    // ---- the graph link (docs/graph-link.md, "Slice 2: engine interface"; link.rs) ---------------------------------------------------------------------
    /// The round's end: the foreign keys a getter holds (`deps`) or any evaluation read in this round are the subscriptions; one nobody reads lives the grace out.
    fn link_round(&mut self, core: &Core, now: f64) {
        if core.own_ns.is_none() { return; }
        crate::span!("link_round");
        let reads = std::mem::take(&mut *core.foreign_reads.borrow_mut());
        if self.link.dirty {
            crate::span!("link_scan");
            self.link.dirty = false;
            self.link.dep_keys = self.deps.iter().filter(|(k, s)| !s.is_empty() && core.is_foreign(&k.0) && !crate::link::is_special(&k.1)).map(|(k, _)| k.clone()).collect();
        }
        let live = |k: &&(String, String)| core.is_replica(&k.0) || !core.docs.contains_key(&k.0);   // an ordinary local entity with a foreign-looking id is nobody's replica
        let mut held: std::collections::BTreeSet<(String, String)> = self.link.dep_keys.iter().filter(live).cloned().collect();
        let lists: Vec<(String, String)> = held.iter().filter(|k| !k.0.split_once("::").map_or(false, |(_, r)| r.starts_with('#'))).map(|k| (k.0.clone(), "parents".to_string())).collect();   // the class set is the owner's on every peer: a held entity's class list is held with it (not a reserved id: `#list:`, `#meta:`)
        held.extend(lists);
        if held.is_empty() && reads.is_empty() && self.link.engaged.is_empty() { return; }
        self.link.update(&held, &reads, now);
    }
    /// The notices since the last call: (subs, unsubs), each `[{eid, props}]` sorted, and the engine time a pending unsub is decidable (`due`).
    pub fn link_drain(&mut self) -> (Vec<J>, Vec<J>, Option<f64>) { let (s, u) = self.link.drain(); (s, u, self.link.due()) }
    /// A reconnect: every live subscription is announced again by the next drain.
    pub fn link_reset(&mut self) { self.link.announced.clear(); }
    /// Whether any getter instance reads one of `props` of `eid` (the engine's own input records): the consumer signal of a published entity (stats.rs, `Activity:main`).
    /// A read of the entity's IDENTITY (`eid`, `cls`, `parents`: what a class check or a listing reads of every entity) is not a read of what it holds, so the caller names the props that are.
    pub fn reads_props_of(&self, eid: &str, props: &[&str]) -> bool { self.deps.keys().any(|(e, p)| e == eid && props.contains(&p.as_str())) }
    /// The keys now subscribed, as (eid, prop): for the tests and for `hello`.
    pub fn link_keys(&self) -> Vec<(String, String)> { self.link.engaged.keys().cloned().collect() }
    /// Retire a namespace (`Vm:<ns>` went): its replicas, notes and subscriptions are forgotten. The entities themselves are the caller's (`remove`).
    pub fn link_forget(&mut self, core: &mut Core, prefix: &str) { core.forget_replicas(prefix); self.link.forget_prefix(prefix); }

    /// Apply what the owner sent about `eid` (docs/graph-link.md, section 15b) as outside writes in ONE round. `Props` is a delta; the readers recompute.
    /// A read of another namespace's entity that stayed pending past its time reads differently now (`Core::timed_out`): the getters that read it run again.
    pub fn wake_read(&mut self, core: &mut Core, host: &dyn Host, eid: &str, prop: &str, now: f64, seq: &mut i64) {
        self.mark(eid, prop);
        self.settle(core, host, now, seq);
    }
    /// The link of `eid`'s namespace came up and the owner has not answered for it: a refusal the seat made itself (`<ns> is not connected`) is dropped, the read is pending again (the owner may publish it) and its readers run.
    pub fn unrefuse(&mut self, core: &mut Core, host: &dyn Host, eid: &str, now: f64, seq: &mut i64) {
        let ours = matches!(core.replicas.get(eid).map(|r| &r.state), Some(crate::link::ReplicaState::Refused(why)) if why.ends_with(" is not connected"));
        if !ours { return; }
        core.replicas.remove(eid);
        for p in self.link.props_of(eid) { self.mark(eid, &p); }
        self.settle(core, host, now, seq);
    }
    pub fn apply_val(&mut self, core: &mut Core, host: &dyn Host, eid: &str, rev: f64, val: LinkVal, now: f64, seq: &mut i64) {
        use crate::link::{Replica, ReplicaState};
        let waking = self.link.props_of(eid);   // what is waiting on this entity (pending, absent, refused) wakes on any change of its state
        match val {
            LinkVal::Props(props) => {
                let was_live = core.replicas.get(eid).map_or(false, |r| r.state == ReplicaState::Live) && core.docs.contains_key(eid);
                let r = core.replicas.entry(eid.to_string()).or_insert(Replica { rev, have: Default::default(), state: ReplicaState::Live });
                r.rev = rev; r.state = ReplicaState::Live;
                if !was_live {
                    if !core.docs.contains_key(eid) { self.arrive(core, eid.to_string(), crate::vm::class_of_eid(eid), Default::default(), now); }
                    for p in &waking { self.mark(eid, p); }
                    for k in ["eid", "cls"] { self.mark(eid, k); }
                }
                let mut work = VecDeque::new();
                for (p, v) in props {
                    let new_have = core.replicas.get_mut(eid).map_or(false, |r| r.have.insert(p.clone()));
                    let old = core.docs.get(eid).and_then(|e| e.props.get(&p).cloned()).unwrap_or(J::Null);
                    if old == v && !new_have { self.mark(eid, &p); continue; }   // pending -> the same null: readers recompute
                    if old == v { continue; }
                    *seq += 1;
                    let w = Write { eid: eid.into(), prop: p, new: v, old, writer: "link:val".into(), chain: json!({}), seq: *seq };
                    // a value the PEER pushed onto its own entity is a change the mind reads (`changes(since)`): `by` is the peer's namespace (the seat's own writes to it are its setters' rows)
                    if let Some((ns, local)) = eid.split_once("::") {
                        if !local.starts_with('#') && !core.docs.get(eid).map_or(false, |e| self.storage_of(&e.cls) == Storage::Virtual) {
                            core.changes.push_back(json!({"seq": w.seq, "eid": w.eid, "prop": w.prop, "new": w.new, "by": ns}));
                            while core.changes.len() > 4096 { core.changes.pop_front(); }
                        }
                    }
                    core.hear(w.clone(), None, now);
                    work.push_back(w);
                }
                self.new_round();
                for w in &work { self.visited.insert((w.eid.clone(), w.prop.clone())); }
                self.run(core, host, work, now, seq);
            }
            LinkVal::Gone | LinkVal::Refused(_) => {
                let state = match val { LinkVal::Refused(why) => ReplicaState::Refused(why), _ => ReplicaState::Gone };
                core.replicas.insert(eid.to_string(), Replica { rev, have: Default::default(), state });
                for p in &waking { self.mark(eid, p); }
                if core.docs.contains_key(eid) { self.remove(core, host, eid, now, seq); } else { self.settle(core, host, now, seq); }
            }
        }
    }

    pub fn react(&mut self, core: &mut Core, host: &dyn Host, w: Write, now: f64, seq: &mut i64) {
        self.new_round();
        self.visited.insert((w.eid.clone(), w.prop.clone()));   // the outside write starts the chain: returning to it is a loop
        self.run(core, host, VecDeque::from([w]), now, seq);
    }

    /// A round: the queued writes run (getters marked, setters fired); when the queue is empty, the dirty getters
    /// recalculate, lowest level first, and a changed value is written (which can queue more). Until both are empty.
    fn run(&mut self, core: &mut Core, host: &dyn Host, mut work: VecDeque<Write>, now: f64, seq: &mut i64) {
        let _round = crate::stats::round();   // the owner's round budget (stats.rs): while this round runs, the door can say what it is running
        crate::span!("run");
        core.last_now = now;
        // the round's cause: stamped on each signal (docs/signals.md). A round that starts from a write takes its writer; a
        // birth (arrive) or a pure settle sets it via `set_round_by` (the host passes the birth's writer).
        if let Some(w) = work.front() { self.round_by = w.writer.clone(); }
        if self.record_setters { self.rec_round += 1; self.rec_phase = 0; self.cur_depth = 0; self.depth_of.clear(); }
        self.spec.clear(); self.commit_log.clear();   // what was kept ahead belongs to one run
        self.in_run = true;
        self.complete_arrivals(core, now);
        self.sync(core, now, seq);
        for e in std::mem::take(&mut self.recon) { self.reconcile_failed(core, &e, seq, now); }
        work.extend(std::mem::take(&mut self.late));
        for k in core.sql_ready() { self.mark_key(&(crate::vm::SQL.to_string(), k)); }   // a query's rows are in
        if !self.inbound_by_host { for (e, cls, props) in core.inbound() { self.arrive(core, e, cls, props, now); } }   // the door pushed an entity (a request): born
        for (e, verb, rec) in core.effect_receipts() {                                       // a driver effect finished
            if !core.docs.contains_key(&e) { continue; }
            let rc = rec.get("rc").cloned().unwrap_or(J::Null);
            let w = format!("driver:{verb}");
            self.emit_unchecked(core, &mut work, &e, &format!("{}_result", verb), rec, &w, seq, now);
            self.emit_unchecked(core, &mut work, &e, &format!("{}_rc", verb), rc, &w, seq, now);
        }
        loop {
            if !core.arrived.is_empty() { self.complete_arrivals(core, now); }   // an evaluation loaded stored entities: they join the field before the next step
            if let Some(w) = work.pop_front() {
                self.step(core, host, &mut work, w, now, seq);
                continue;
            }
            if !self.woken.is_empty() { self.wake_sleepers(core, now); continue; }
            if self.dirty.is_empty() && !self.deferred.is_empty() { self.settle_deferred(core, &mut work, now, seq); continue; }
            if self.record_setters && !self.dirty.is_empty() { self.rec_phase += 1; self.cur_depth = 0; }   // the queue is empty: a getter's value begins a new phase
            let Some((_, e, gi)) = self.dirty.pop_first() else {
                // the run is quiet: an entity whose class entry flipped too often settles to what its `failed` says, without waking anyone
                let held = std::mem::take(&mut self.class_deferred);
                for e in held { self.sync_class(core, &e, true, seq, now); }
                break;
            };
            // a getter of a class the entity no longer has (its `parents` changed after something marked it) computes nothing
            if core.is_replica(&e) || !core.docs.get(&e).map_or(false, |d| class_rank(core, &e, d, &self.getters[gi].cls).is_some()) { continue; }
            let (t0, lvl) = (std::time::Instant::now(), self.glevel[gi]);
            let same = if self.record_setters { 1 + self.dirty.range((lvl, String::new(), 0)..(lvl + 1, String::new(), 0)).count() } else { 0 };
            let v = self.compute_or_spec(core, host, (lvl, e.clone(), gi), now, seq);
            work.extend(std::mem::take(&mut self.late));   // what the compute wrote for a failure (`failed`, the class entry) is heard like any write
            let Some(v) = v else { continue };
            let prop = self.getters[gi].prop.clone();
            if self.record_setters {
                let changed = core.docs.get(&e).map_or(true, |d| d.props.get(&prop) != Some(&v));
                self.rec_order += 1;
                self.getter_records.push(GetterRecord { order: self.rec_order, round: self.rec_round, phase: self.rec_phase, level: lvl, same_level: same, eid: e.clone(), cls: self.getters[gi].cls.clone(), prop: prop.clone(), us: t0.elapsed().as_micros() as u64, changed });
            }
            let v0 = core.version.load(std::sync::atomic::Ordering::Relaxed);
            self.emit_getter(core, &mut work, &e, &prop, v, seq, now);
            self.commit_bumps += core.version.load(std::sync::atomic::Ordering::Relaxed).wrapping_sub(v0);
        }
        self.spec.clear(); self.commit_log.clear();
        self.quiet_load.clear();
        self.wake_chain = false;
        // an entity that is back and has settled keeps no remembered values: what changes from now on fires as any change does
        self.sleep_old.retain(|(e, _), _| !core.docs.contains_key(e));
        self.in_run = false;
        self.link_round(core, now);
    }

    /// The round is quiet (every setter and getter of the cascade has run): each deferred result reads what its written property holds NOW and is written to its target as if the block had said `<target> = <that value>`.
    /// A refused write gives null, and the reason is the receipt it left on the entity that ran the setter (`refused`).
    fn settle_deferred(&mut self, core: &mut Core, work: &mut VecDeque<Write>, now: f64, seq: &mut i64) {
        for d in std::mem::take(&mut self.deferred) {
            let v = match &d.src {
                Ok((e, p)) => core.docs.get(e).and_then(|x| x.props.get(p)).cloned().unwrap_or(J::Null),
                Err(_) => J::Null,   // refused: nothing was set; the refusal is the `refused` receipt on the entity that ran the setter
            };
            let mut binds = d.binds.clone();
            binds.push(("__eval".to_string(), crate::vm::Item::Val(v)));
            if let Ok(st) = crate::syntax::assignment(&d.lhs, "__eval") { let _ = self.run_writes(core, work, &d.eid, &d.wprop, &d.name, &d.pack, &[st], &binds, now, seq); }
        }
    }

    /// Load a stored entity that is not loaded yet (a lazy class), as a restore does: its row's properties (a getter's value is computed again), its `updated`, its
    /// getters dirty. A write calls this before it looks for its target, so a setter finds the stored entity and never makes it anew. -> whether it loaded.
    pub fn ensure(&mut self, core: &mut Core, eid: &str, now: f64) -> bool {
        core.last_now = now;
        let loaded = core.fault_one(eid);
        if loaded || !core.arrived.is_empty() { self.complete_arrivals(core, now); }
        loaded
    }

    /// Register the entities a read loaded in the middle of an evaluation (`Core::fault_one`): as `arrive` does, minus the load itself. Their getters recompute (the stored
    /// values were read right away, the recompute corrects what changed since), what listed their class (`instances`) or read their fields recalculates.
    pub fn complete_arrivals(&mut self, core: &mut Core, now: f64) {
        let _ = now;
        let arrived = std::mem::take(&mut core.arrived);
        for e in arrived {
            let Some(d) = core.docs.get(&e) else { continue };
            let (cls, keys, parents): (String, Vec<String>, Option<J>) = (d.cls.clone(), d.props.keys().cloned().collect(), d.props.get("parents").cloned());
            self.mark_key_with(&(crate::vm::CLASS_READ.to_string(), cls), false);
            if let Some(p) = &parents { self.mark_class_reads_named(&crate::vm::parent_names(p)); }
            self.known.insert(e.clone());
            self.loaded.insert(e.clone());
            self.quiet_load.insert(e.clone());
            if d.props.contains_key("failed") { self.recon.insert(e.clone()); }
            for gi in self.getters_of(core, &e) { self.dirty.insert((self.glevel[gi], e.clone(), gi)); }
            for p in keys { self.mark_key_with(&(e.clone(), p), false); }
            // what read this eid while it was not there (its `eid`, its class) reads it now
            for k in ["eid", "cls", crate::vm::UPDATED, crate::vm::BORN_BY] { self.mark_key_with(&(e.clone(), k.to_string()), false); }
        }
    }

    /// An entity arrives from outside (the door's request, the host's birth): loaded and known, its getters and what read its
    /// fields dirty for the next round, which also fires the setters on its writes (a birth by `sync` runs none: that is a rebuild).
    pub fn arrive(&mut self, core: &mut Core, e: String, cls: String, props: serde_json::Map<String, J>, now: f64) {
        let keys: Vec<String> = props.keys().cloned().collect();
        self.mark_class_reads_of(&cls, props.get("parents"));      // an arrival is a birth: what lists the class (`instances`) recalculates, and each kind in its class list
        if props.contains_key("failed") { self.recon.insert(e.clone()); }
        core.load(e.clone(), cls, props, None, now);
        self.known.insert(e.clone());
        for gi in self.getters_of(core, &e) { self.dirty.insert((self.glevel[gi], e.clone(), gi)); }
        for p in keys { self.mark(&e, &p); }
    }

    /// Computes the getters of `eid` that are dirty, lowest level first, as the settle loop would later, and says what they got (what they write is heard as any write).
    fn compute_dirty_of(&mut self, core: &mut Core, host: &dyn Host, work: &mut VecDeque<Write>, eid: &str, now: f64, seq: &mut i64) {
        if !self.loaded.remove(eid) { return; }   // only an entity a write has just loaded from the store: any other write keeps the order setters were written for (a setter reads the getters as they were before the write)
        let mine: Vec<(usize, String, usize)> = self.dirty.iter().filter(|(_, e, _)| e == eid).cloned().collect();
        for key in mine {
            self.dirty.remove(&key);
            let (_, e, gi) = key;
            if !core.docs.get(&e).map_or(false, |d| class_rank(core, &e, d, &self.getters[gi].cls).is_some()) { continue; }
            let v = self.compute(core, Some(host), &e, gi, now, seq);
            work.extend(std::mem::take(&mut self.late));
            let Some(v) = v else { continue };
            let prop = self.getters[gi].prop.clone();
            self.emit_getter(core, work, &e, &prop, v, seq, now);
        }
    }

    fn step(&mut self, core: &mut Core, host: &dyn Host, work: &mut VecDeque<Write>, w: Write, now: f64, seq: &mut i64) {
        if self.record_setters { self.cur_depth = self.depth_of.remove(&w.seq).unwrap_or(0); }
        if w.prop == "parents" {   // a class list changed (a replica's owner moved it, a kind was stamped or written): what lists a class the entity gained or lost (`instances`) recalculates
            let names: Vec<String> = crate::vm::parent_names(&w.old).into_iter().chain(crate::vm::parent_names(&w.new)).collect();
            self.mark_class_reads_named(&names);
        }
        // a write that lands on a REPLICA only wakes what reads it: no setter, no driver, no learner (docs/graph-link.md, section 2)
        if core.is_replica(&w.eid) {
            self.mark(&w.eid, &w.prop); self.mark_refs(&w.prop, &w.old, &w.new);
            return;
        }
        // A getter is computed when it is wanted (operator 2026-11-24): the setters of this write read the entity's getters, and a getter of an entity that has no value yet (a stored
        // entity this write loaded: its row holds no getter value) is dirty. Those are computed first, so a setter never reads a getter that is only waiting for its turn in the queue.
        self.compute_dirty_of(core, host, work, &w.eid, now, seq);
        self.driver_effect(core, work, &w, now, seq);
        self.mark(&w.eid, &w.prop);
        // a property the entity did not hold is a change of its names: what read `meta` of it (tracked as a read of `parents`) runs again
        if w.old.is_null() && !w.new.is_null() { self.mark(&w.eid, "parents"); }
        if w.prop == crate::vm::VECTOR_PROP { if let Some(c) = core.docs.get(&w.eid).map(|e| e.cls.clone()).filter(|c| core.is_mapped(c)) { self.mark_key(&(crate::vm::VECTORS_READ.to_string(), c)); } }
        // a `parents` write names kinds the entity did not have at its birth: the getters of those kinds are computed in this round (a getter
        // that gets a value then is an ordinary change: its setters fire)
        if w.prop == "parents" && w.writer == "field:error" {
            // the VM's own class entry: no getter of the entity changes with it (the class declares no getter but `failed`), what lists the class or reads the list wakes
            self.mark_key(&(crate::vm::CLASS_READ.to_string(), crate::vm::ERROR_CLASS.to_string()));
        } else if w.prop == "parents" && self.known.contains(&w.eid) && w.new != w.old {
            for gi in self.getters_of(core, &w.eid) { self.dirty.insert((self.glevel[gi], w.eid.clone(), gi)); }
            // the classes the entity lost: what their getters wrote is cleared (as a removed pack's), unless another class still has the getter
            let gone = self.lost_props(core, &w.eid, &w.old);
            for p in gone { self.emit_unchecked(core, work, &w.eid, &p, J::Null, "class-dropped", seq, now); }
            // a person's list is the whole list: the class `Error` follows `failed` anyway
            self.sync_class(core, &w.eid, false, seq, now);
            work.extend(std::mem::take(&mut self.late));
        }
        self.mark_refs(&w.prop, &w.old, &w.new);
        // A FIRE (`fired_<k>`, the host's write when a definition's armed second came): the timer it answers is spent; a recurring one is armed for its next second; a getter is computed again
        let fire = self.fire_of(core, &w);
        if let Some((pp, plan)) = &fire {
            let at = w.new.as_f64().unwrap_or(now);
            let key = (w.eid.clone(), pp.clone());
            if self.armed.get(&key).map_or(false, |a| *a <= at_key(at)) { self.disarm(&key); }
            if let Some(n) = plan.every { self.arm(key.clone(), at + n * (((now - at) / n).floor() + 1.0).max(1.0)); }
            if let Some(t) = &plan.cron {   // from the second that fired; when that is already past (a late wake) from now: the slots between are skipped
                match crate::cron::next(t, at).and_then(|n| if n > now { Ok(n) } else { crate::cron::next(t, now) }) { Ok(n) => self.arm(key, n), Err(_) => {} }
            }
            if !plan.setter { for gi in self.getters_of(core, &w.eid) { if self.getters[gi].prop == plan.of && self.getters[gi].plan.is_none() { self.dirty.insert((self.glevel[gi], w.eid.clone(), gi)); } } }
        }
        {
            let cls = core.docs.get(&w.eid).map(|e| e.cls.clone()).unwrap_or_default();
            if w.prop == "status" && BLOCKER_CLASSES.contains(&cls.as_str()) && !self.has_getter("Task", "open_blockers") {
                self.recount(core, work, &w.eid, seq, now);
            }
        }
            if self.learn.is_some() { self.learn_on(core, host, work, &w, seq, now); }
            if self.adapters { self.adapters_on(core, work, &w, seq, now); }
            if self.recall { self.recall_on(core, work, &w, seq, now); }
            let addition = self.additions.remove(&w.seq);
            let key = self.keyed.remove(&w.seq);
            // an addition or a key: the property holds just that while its handler runs
            if addition || key.is_some() { if let Some(d) = core.docs.get_mut(&w.eid) { d.props.insert(w.prop.clone(), w.new.clone()); } }
            // a value WRITTEN to a property is what it holds now: the failure its getter left goes, so the handlers read the value, not the error
            if !w.new.is_null() && !w.writer.starts_with("field:getter:") && w.writer != "field:rebuild" { self.set_failure(core, &w.eid, &w.prop, None, seq, now); }
            if w.writer.starts_with(DIRECT) { return; }   // rule 6: an own-name store bypasses the setters (getters above still ran)
            // A DICT WRITTEN WHOLE to a property with a keyed handler writes those keys, one write each; the keys it does not name are untouched
            if !addition && key.is_none() && !w.writer.starts_with("field:getter:") && w.writer != "field:rebuild" {
                if let J::Object(m) = &w.new {
                    if self.setters.iter().any(|s| !s.key.is_empty() && s.prop == w.prop && core.is_a(host, &w.eid, &s.cls)) {
                        if let Some(d) = core.docs.get_mut(&w.eid) { d.props.remove(&w.prop); }
                        for (k, v) in m {
                            if !self.visited.insert((w.eid.clone(), format!("{}[{k}]", w.prop))) { continue; }
                            let mut one = serde_json::Map::new();
                            one.insert(k.clone(), v.clone());
                            self.emit_unchecked(core, work, &w.eid, &w.prop, J::Object(one), &w.writer, seq, now);
                            self.keyed.insert(*seq, k.clone());
                        }
                        for gi in self.getters_of(core, &w.eid) { if self.getters[gi].prop == w.prop { self.dirty.insert((self.glevel[gi], w.eid.clone(), gi)); } }
                        return;
                    }
                }
            }
            let hits: Vec<usize> = (0..self.setters.len())
                .filter(|&i| self.setters[i].prop == w.prop && core.is_a(host, &w.eid, &self.setters[i].cls) && !(self.setters[i].on_write && (w.writer.starts_with("field:getter:") || w.writer == "field:rebuild")) && (self.setters[i].on_load || !w.writer.ends_with(":load")) && self.setters[i].on_append == addition && self.setters[i].key.is_empty() == key.is_none()).collect();
            // a fire of a setter runs that setter, once, as if its own property had been written
            let hits: Vec<usize> = match &fire { Some((_, p)) if p.setter => (0..self.setters.len()).filter(|&i| self.setters[i].name == p.of && core.is_a(host, &w.eid, &self.setters[i].cls)).collect(), Some(_) => vec![], None => hits };
            let recompute = hits.iter().any(|&i| self.setters[i].on_write || self.setters[i].on_append);
            self.trigger_virtual = core.docs.get(&w.eid).map_or(false, |e| self.storage_of(&e.cls) == Storage::Virtual);
            for i in hits {
                let _count = crate::stats::scope(crate::stats::KIND_SETTER, &self.setters[i].cls, &w.prop, &self.setters[i].pack, &w.eid);   // eval accounting (stats.rs)
                let name = self.setters[i].name.clone();
                let st_now = self.setters[i].clone();
                if self.record_setters { core.rec_begin(); self.rec_writes = Some(vec![]); }   // the read and write sets of THIS run (docs/waves.md, 5c)
                self.key_bind = key.as_ref().map(|k| (st_now.key.clone(), k.clone()));
                let chosen = self.choose_branch(core, &w.eid, &st_now, now, seq);
                let Some(writes) = chosen else { self.finish_record(core, &w, &name, i, false); continue };
                let pack = self.setters[i].pack.clone();
                // in written order; a FOR's list is read when the FOR is reached (it sees what the writes above made)
                let (writes0, receipts0) = (self.writes, self.receipt_n);
                let outer = std::mem::replace(&mut self.below, st_now.below.clone());
                self.undo = Some(Undo { writes: vec![], births: vec![], receipts: vec![], work: work.len(), out: self.out.len(), seq: *seq });
                self.run_no += 1;
                let bound: Vec<(String, crate::vm::Item)> = self.key_bind.iter().map(|(n, k)| (n.clone(), crate::vm::Item::Val(json!(k)))).collect();
                let trigger = self.setters[i].prop.clone();
                let ran = self.run_writes(core, work, &w.eid, &trigger, &name, &pack, &writes, &bound, now, seq);
                self.below = outer;
                let undo = self.undo.take();
                self.finish_record(core, &w, &name, i, true);
                // a setter run that failed or was refused anywhere leaves nothing but its receipt
                let failed = ran.is_err() || self.receipt_n != receipts0;
                if failed { if let Some(u) = undo { self.rollback(core, work, u, now, seq); } }
                if let Err(e) = ran {
                    let reason = format!("error in setter {}: {}; the setter made no change", name, e);
                    self.receipt(core, &w.eid, &name, reason, J::Null, seq, now);
                } else if !failed && self.writes > writes0 {
                    // the setter's next GOOD run (it wrote, and was refused nowhere) clears the receipt it left earlier on this entity, if that is still what `refused` says
                    if let Some((by, reason)) = self.refused_by.get(&w.eid).cloned() {
                        if by == name {
                            self.refused_by.remove(&w.eid);
                            if core.docs.get(&w.eid).and_then(|e| e.props.get("refused")) == Some(&json!(reason)) { self.emit_unchecked(core, work, &w.eid, "refused", J::Null, "setter-ok", seq, now); }
                        }
                    }
                }
            }
            // a property written through an `on-write` is its getter's again: it is computed from its sources now
            if recompute { for gi in self.getters_of(core, &w.eid) { if self.getters[gi].prop == w.prop { self.dirty.insert((self.glevel[gi], w.eid.clone(), gi)); } } }
            self.trigger_virtual = false;
    }

    /// A setter run that failed is undone (docs/waves.md, 5f): the values it replaced come back, the entities it made are gone, what it queued (the setters, getters and effects those writes
    /// would have started) is dropped, and what read the cells it touched recomputes from the restored state.
    fn rollback(&mut self, core: &mut Core, work: &mut VecDeque<Write>, u: Undo, now: f64, seq: &mut i64) {
        work.truncate(u.work);
        self.out.truncate(u.out);
        self.out.extend(u.receipts.into_iter().filter(|o| o["eid"].as_str().map_or(false, |e| !u.births.iter().any(|b| b == e))));   // the receipts stand
        core.changes.retain(|c| c["seq"].as_i64().map_or(true, |s| s <= u.seq));
        for (eid, prop, old, checked) in u.writes.into_iter().rev() {
            if u.births.contains(&eid) { continue; }
            if checked { self.visited.remove(&(eid.clone(), prop.clone())); }
            let cur = core.docs.get(&eid).and_then(|e| e.props.get(&prop).cloned()).unwrap_or(J::Null);
            *seq += 1;
            core.hear(Write { eid: eid.clone(), prop: prop.clone(), new: old.clone(), old: cur.clone(), writer: "field:undo".into(), chain: json!({}), seq: *seq }, None, now);
            self.mark(&eid, &prop);
            self.mark_refs(&prop, &cur, &old);
        }
        self.forget(core, &u.births, now, seq);
    }

    /// Close the window `step` opened for one setter run and keep its record.
    fn finish_record(&mut self, core: &Core, w: &Write, name: &str, i: usize, ran: bool) {
        if !self.record_setters { return; }
        let reads = core.rec_end();
        let mut writes = self.rec_writes.take().unwrap_or_default();
        writes.sort(); writes.dedup();
        self.rec_order += 1; self.setter_records.push(SetterRecord { order: self.rec_order, eid: w.eid.clone(), trigger: w.prop.clone(), name: name.to_string(), pack: self.setters[i].pack.clone(), seq: w.seq, round: self.rec_round, phase: self.rec_phase, depth: self.cur_depth, ran, reads, writes });
    }

    /// WHEN / ELSE WHEN / ELSE of a setter: the first true branch's writes, only it. A condition that errors stops the setter: nothing is written and a
    /// receipt says why (it never falls through to ELSE).
    fn choose_branch(&mut self, core: &mut Core, eid: &str, st: &OnSet, now: f64, seq: &mut i64) -> Option<Vec<(String, String, String)>> {
        let truthy = |v: &J| match v {
            J::Bool(b) => *b, J::String(s) => !s.is_empty(), J::Number(n) => n.as_f64().map_or(false, |f| f != 0.0), _ => false };
        let branches: Vec<(String, Vec<(String, String, String)>)> = std::iter::once((st.when.clone(), st.writes.clone())).chain(st.els.clone()).collect();
        for (c, wr) in branches {
            let mut extra = vec![("clock", json!(now))];
            if let Some((n, k)) = &self.key_bind { extra.push((n.as_str(), json!(k))); }
            match core.eval_json(&c, &me(eid), &extra) {
                Ok(v) if truthy(&v) => return Some(wr),
                Ok(_) => {}
                Err(e) => {
                    let reason = format!("error in setter {}: WHEN {}: {}; the setter wrote nothing", st.name, c, e);
                    self.receipt(core, eid, &st.name, reason, J::Null, seq, now);
                    return None;
                }
            }
        }
        None
    }

    /// `a.p[key] = value` where `p` of `a` has a keyed handler: one write of one key, queued for that handler. -> whether it was one (else the statement is what it was: `a.p` names an entity).
    #[allow(clippy::too_many_arguments)]
    fn write_key(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, name: &str, target: &str, prop: &str, value: &str,
                 vars: &[(&str, &str)], extra: &[(&str, J)], now: f64, seq: &mut i64) -> bool {
        // the two ways it is written: `a.p['lit'] = v` parses as (a.p, lit); `a.p[expr] = v` as (a, p[expr])
        let (base, map, key) = match prop.strip_suffix(']').and_then(|p| p.split_once('[')) {
            Some((m, k)) if !m.is_empty() => (target, m, Err(k)),
            _ => match target.rsplit_once('.') { Some((b, m)) => (b, m, Ok(prop)), None => return false },
        };
        let Some(t) = (if is_me(base) { Some(eid.to_string()) } else { core.eval_ref(base, vars, extra) }) else { return false };
        let classes = classes_of(core, &t);
        if !self.setters.iter().any(|s| !s.key.is_empty() && s.prop == map && classes.iter().any(|c| c.eq_ignore_ascii_case(&s.cls))) { return false; }
        let key = match key {
            Ok(k) => k.to_string(),
            Err(e) => match core.eval_json(e, vars, extra) { Ok(J::String(s)) if !s.is_empty() => s, _ => { self.receipt(core, eid, name, format!("refused: {target}.{prop}: the key is not a text"), J::Null, seq, now); return true; } },
        };
        let v = match core.eval_value(value, vars, extra) {
            Ok(v) if !matches!(v, crate::expr::V::Error(_)) => match crate::expr::to_json(&v) { Ok(j) => j, Err(_) => return true },
            _ => { self.receipt(core, eid, name, format!("refused: {target}.{prop} = {value}: the value could not be computed"), J::Null, seq, now); return true; }
        };
        // one write per key in a round, as for a property: two handlers writing each other's keys stop
        if !self.visited.insert((t.clone(), format!("{map}[{key}]"))) {
            self.receipt(core, eid, name, format!("loop: {t}.{map}[{key}] was already written this round; refused {v}"), J::Null, seq, now);
            return true;
        }
        let mut one = serde_json::Map::new();
        one.insert(key.clone(), v);
        if let Some(d) = core.docs.get_mut(&t) { d.props.remove(map); }
        self.emit_unchecked(core, work, &t, map, J::Object(one), name, seq, now);
        self.keyed.insert(*seq, key);
        true
    }

    /// A chosen branch's writes, in order: FOR blocks run their body once per item of their list, read when the
    /// FOR is reached, the loop name bound to the item (an entity, or a value); nested FORs too. An error in a FOR's
    /// list stops here (the writes above it stand).
    fn run_writes(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, wprop: &str, name: &str, pack: &str,
                  ws: &[(String, String, String)], binds: &[(String, crate::vm::Item)], now: f64, seq: &mut i64) -> Result<(), String> {
        let mut binds = binds.to_vec();      // a local joins them for the lines below it, in this block only
        let mut k = 0;
        while k < ws.len() {
            let (target, prop, value) = &ws[k];
            if target == crate::syntax::LET {
                self.last = None;
                let item = { let (vars, extra) = scope(eid, &binds, now); core.eval_item(value, &vars, &extra).map_err(|e| format!("{} = {}: {}", prop, value, e))? };
                binds.retain(|(n, _)| n != prop);
                binds.push((prop.clone(), item));
                k += 1;
                continue;
            }
            if target == crate::syntax::FOR {
                let mut depth = 0; let mut j = k + 1;
                while j < ws.len() {
                    if ws[j].0 == crate::syntax::FOR { depth += 1; }
                    if ws[j].0 == crate::syntax::END { if depth == 0 { break; } depth -= 1; }
                    j += 1;
                }
                let items = {
                    let (vars, extra) = scope(eid, &binds, now);
                    core.eval_items(value, &vars, &extra).map_err(|e| format!("FOR {} IN {}: {}", prop, value, e))?
                };
                for it in items {
                    let mut b = binds.to_vec();
                    b.retain(|(n, _)| n != prop);
                    b.push((prop.clone(), it));
                    self.run_writes(core, work, eid, wprop, name, pack, &ws[k + 1..j.min(ws.len())], &b, now, seq)?;
                }
                k = j + 1;
                continue;
            }
            k += 1;
            if target == crate::syntax::APPLY {
                // `APPLY <expr>` runs a text of statements; `<target> = eval(<text>)` (the target is `prop`) runs it and gives the target the RESULT of its last line: a bare expression's value; a write's value
                // as the property holds it once the whole setter hierarchy ran (the target is written when the round is quiet); a refused write's null (its reason is the `refused` receipt on this entity); null for anything else
                let kw = if prop.is_empty() { "APPLY" } else { "eval" };
                if self.apply_depth >= 32 { return Err(format!("{} {}: statements applying statements deeper than 32 (a block applies itself?)", kw, value)); }
                let text = { let (vars, extra) = scope(eid, &binds, now); match core.eval_json(value, &vars, &extra) { Ok(J::String(t)) => t, Ok(J::Null) => String::new(), Ok(o) => return Err(format!("{} {}: a text of statements, got {}", kw, value, o)), Err(e) => return Err(format!("{} {}: {}", kw, value, e)) } };
                if prop.is_empty() && text.is_empty() { continue; }
                // a `<target> = eval(<text>)` that fails leaves the receipt and the setter goes on (as a refused write does); a bare `APPLY` stops the setter
                let parsed = if prop.is_empty() {
                    crate::syntax::parse_block(&text).map(|b| (b, None))
                } else {
                    crate::syntax::parse_block_value(&text).and_then(|(mut b, tail)| { if let Some(t) = &tail { b.push(crate::syntax::assignment(prop, t)?); } Ok((b, tail)) })
                };
                let (block, tail): (Vec<(String, String, String)>, Option<String>) = match parsed {
                    Ok(x) => x,
                    Err(e) => { if prop.is_empty() { return Err(format!("{} {}: {}", kw, value, e)); } self.receipt(core, eid, name, format!("error: {} {}: {}", kw, value, e), J::Null, seq, now); continue; }
                };
                self.last = None;
                self.apply_depth += 1;
                let r = self.run_writes(core, work, eid, wprop, name, pack, &block, &binds, now, seq);
                self.apply_depth -= 1;
                if let Err(e) = r {
                    if prop.is_empty() { return Err(format!("{} {}: {}", kw, value, e)); }
                    self.receipt(core, eid, name, format!("error: {} {}: {}", kw, value, e), J::Null, seq, now);
                    continue;
                }
                if !prop.is_empty() && tail.is_none() {
                    match self.last.take() {
                        Some(src) => self.deferred.push(Deferred { eid: eid.to_string(), wprop: wprop.to_string(), name: name.to_string(), pack: pack.to_string(), binds: binds.clone(), lhs: prop.clone(), src }),
                        None => {
                            let none = crate::syntax::assignment(prop, "None").map_err(|e| format!("{} {}: {}", kw, value, e))?;
                            self.run_writes(core, work, eid, wprop, name, pack, &[none], &binds, now, seq)?;
                        }
                    }
                }
                continue;
            }
            if target == crate::syntax::SUPER {
                // the setter this one replaced, here: its own WHEN decides, its writes run as this one's, its `super` runs the next one down
                let Some(low) = self.below.take() else { continue };
                let chosen = self.choose_branch(core, eid, &low, now, seq);
                if let Some(lw) = chosen {
                    self.below = low.below.clone();
                    let r = self.run_writes(core, work, eid, wprop, name, &low.pack, &lw, &binds, now, seq);
                    self.below = Some(low);
                    r?;
                } else { self.below = Some(low); }
                continue;
            }
            if target == crate::syntax::END { continue; }
            if prop == crate::syntax::CTOR {
                self.construct(core, work, eid, name, pack, target, value, &binds, now, seq);
                continue;
            }
            if prop == crate::syntax::KILL {
                self.kill(core, work, eid, name, pack, target, value, &binds, now, seq);
                continue;
            }
            let (vars, extra) = scope(eid, &binds, now);
            if self.write_key(core, work, eid, name, target, prop, value, &vars, &extra, now, seq) { continue; }
            // `+=`: the mark comes off the field; the value is joined to what the property holds, below
            let append = prop.starts_with(crate::syntax::APPEND);
            let plain: String = crate::syntax::written(prop).to_string();
            let prop = &plain;
            // `<target>.[<expr>] = v`: the property's name is computed (non-empty text; anything else writes nothing)
            let dynamic: String;
            let prop: &String = if let Some(inner) = prop.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
                match core.eval_json(inner, &vars, &extra) {
                    Ok(J::String(s)) if !s.is_empty() => { dynamic = s; &dynamic }
                    _ => continue,
                }
            } else { prop };
            // LAYERS: stacked setters writing one target in a round: the FIRST write wins (the top layer's). A later line of ANOTHER pack is
            // skipped here, before its right-hand side is evaluated and without any effect; inside one pack a second write is the loop error.
            let mut claim: Option<(String, String)> = None;
            if target != LLM_CALL && !pack.is_empty() {
                let t = if is_me(target) { Some(eid.to_string()) } else { core.eval_ref(target, &vars, &extra) };
                if let Some(t) = t {
                    // only SIBLINGS compete: setters fired by the SAME write (the stacked layers of one trigger). A write made by a setter fired by another write (the door's `entity_write` is a setter of
                    // the `Request`; Memo's `fix` is fired by what it wrote) is an INPUT to the class: it is not a rival, and the class's own setters answer it normally
                    let me = (eid.to_string(), wprop.to_string());
                    match self.claimed.get(&(t.clone(), prop.clone())).cloned() {
                        Some((by, _, te, tp)) if by != pack && (te.as_str(), tp.as_str()) == (me.0.as_str(), me.1.as_str()) => {
                            // a setter rewriting the very property that fired it is not skipped in silence: the entity says who won
                            if t == eid && prop == wprop {
                                self.receipt(core, eid, name, format!("refused: `{name}` (pack {pack}) rewrote `{prop}`, the property that fired it, and was skipped: pack {by} wrote {t}.{prop} first, and between stacked layers the first write wins (see docs/c1f-layers.md); a value derived from another is a getter, which composes across layers"), J::Null, seq, now);
                            }
                            self.skipped.insert((t, prop.clone(), pack.to_string(), name.to_string()), by);
                            continue;
                        }
                        Some((by, _, te, tp)) if by == pack && (te.as_str(), tp.as_str()) == (me.0.as_str(), me.1.as_str()) => {}
                        _ => claim = Some((t, prop.clone())),   // nobody yet, or a claim made for another write: this write is the first of ITS trigger's siblings
                    }
                }
            }
            if prop == crate::vm::UPDATED {
                self.receipt(core, eid, name, format!("refused: `{UPDATED_PROP}` is provided by the VM (the time of the entity's last write) and is read-only: no setter writes it"), J::Null, seq, now);
                continue;
            }
            if prop == crate::vm::BORN_BY {
                self.receipt(core, eid, name, format!("refused: `{}` is provided by the VM (the entity whose setter was running when the entity was born) and is read-only: no setter writes it", crate::vm::BORN_BY), J::Null, seq, now);
                continue;
            }
            if prop == "cls" || prop == "eid" {
                self.receipt(core, eid, name, format!("refused: `{prop}` is provided by the VM ({}) and is read-only: no setter writes it (a class is set at birth with a constructor)", crate::vm::vm_provided(prop).unwrap_or("")), J::Null, seq, now);
                continue;
            }
            if target.starts_with("Getter:") || target.starts_with("Setter:") {
                if core.is_def(target) {
                    self.receipt(core, eid, name, format!("refused: `{target}` is a definition the engine exposes as an entity (read-only): change the pack that defines it"), J::Null, seq, now);
                    continue;
                }
            }
            if prop == crate::vm::PINNED {
                self.receipt(core, eid, name, format!("refused: `{prop}` is provided by the VM (the reason an entity cannot be unloaded) and is read-only: no setter writes it"), J::Null, seq, now);
                continue;
            }
            let mut nil: Option<crate::expr::Reason> = None;   // a null that has a reason keeps it on the property (`why(x)` reads it), and so do the reasoned nulls inside a list or a dict
            let mut nested: Vec<(String, crate::expr::Reason)> = vec![];
            let v = match core.eval_value(value, &vars, &extra) {
                Ok(crate::expr::V::Error(r)) => {
                    // an Error is never stored: the write is refused, loudly, and the old value stays
                    self.receipt(core, eid, name, format!("refused: {target}.{prop} = {r} (an Error is never stored: the write was not made; read it with `is Error` or `why(x)`, or fix what failed)"), J::Null, seq, now);
                    continue;
                }
                Ok(v) => { if let crate::expr::V::Nil(r) = &v { nil = Some(r.clone()); } nested = crate::expr::nested_nulls(&v); match crate::expr::to_json(&v) { Ok(j) => j, Err(_) => continue } }
                Err(e) => { self.receipt(core, eid, name, format!("error: {target}.{prop} = {value}: {}", e.strip_prefix("error: ").unwrap_or(&e)), J::Null, seq, now); continue }   // a write whose value cannot be computed says so
            };
            // an `on-append` takes the addition itself: nothing is joined here, but the additions of one run are one
            let handed = append && { let t = if is_me(target) { Some(eid.to_string()) } else { core.eval_ref(target, &vars, &extra) };
                t.map(|t| classes_of(core, &t)).map_or(false, |cl| self.setters.iter().any(|s| s.on_append && s.prop == *prop && cl.iter().any(|c| c.eq_ignore_ascii_case(&s.cls)))) };
            let v = if !append { v } else {
                let Some(t) = (if is_me(target) { Some(eid.to_string()) } else { core.eval_ref(target, &vars, &extra) }) else { continue };
                if v.is_null() { continue; }
                // what the property holds as this setter sees it: a write of it still on the way counts
                let old = if handed {
                    work.iter().rev().find(|w| w.eid == t && w.prop == *prop && self.additions.contains(&w.seq)).map(|w| w.new.clone()).unwrap_or(J::Null)
                } else {
                    work.iter().rev().find(|w| w.eid == t && w.prop == *prop).map(|w| w.new.clone())
                        .or_else(|| core.docs.get(&t).and_then(|d| d.props.get(prop.as_str())).cloned()).unwrap_or(J::Null)
                };
                match (old, v) {
                    (J::Null, v) => v,
                    (J::String(a), J::String(b)) => J::String(a + &b),
                    (J::Array(mut a), J::Array(b)) => { a.extend(b); J::Array(a) }
                    (J::Number(a), J::Number(b)) => match (a.as_i64(), b.as_i64()) {
                        (Some(x), Some(y)) if x.checked_add(y).is_some() => json!(x + y),
                        _ => json!(a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)),
                    },
                    (old, v) => {
                        self.receipt(core, eid, name, format!("refused: {target}.{prop} += {value}: {v} cannot be appended to {old} (text to text, a list to a list, a number to a number)"), J::Null, seq, now);
                        continue;
                    }
                }
            };
            if let Some(k) = claim { self.claimed.insert(k, (pack.to_string(), name.to_string(), eid.to_string(), wprop.to_string())); }   // a write that was made: it is the first of its trigger's siblings
            if target == LLM_CALL {
                if self.calls_refused && self.owner_of(LLM_CLASS).is_none() { self.receipt(core, eid, name, format!("refused: `{LLM_CALL}` does nothing on this seat (it has no model-call effect): the call was not made; ask the model through a chat message instead"), J::Null, seq, now); continue; }
                self.calls.push(v);
                continue;
            }
            let tgt = if is_me(target) { Some(eid.to_string()) } else { core.eval_ref(target, &vars, &extra) };
            let Some(tgt) = tgt else { continue };
            // an entity another namespace owns is not this VM's to change: the write goes to its owner (the host appends it to the pending writes of the owner's link, which carries it; the owner decides)
            if self.forward(core, eid, name, &tgt, prop, v.clone(), seq, now) { continue; }
            let tgt_cls = crate::vm::class_of_eid(&tgt);
            if let Some(why) = match (tgt_cls.as_str(), prop.as_str()) {
                ("Pack", "granted_by" | "loaded" | "error" | "state") => Some("the host writes it from what it did with the pack's text; read it, and write `text` to change the pack"),
                ("Boot", "started") => Some("the seat announces its own start once, after the field engine is up; a setter on it reacts, none writes it"),
                ("Request", "authed" | "sub" | "claims") => Some("the door writes who a request is from its verified token; no setter claims an identity"),
                _ => None,
            } {
                self.receipt(core, eid, name, format!("refused: {tgt_cls}.{prop} is not written by a setter: {why}"), J::Null, seq, now);
                continue;
            }
            let grant = tgt.strip_prefix("Pack:").filter(|n| !n.is_empty() && prop == "privileged").map(String::from);
            if grant.is_some() {
                if let Err(why) = self.grant_check(pack) { self.receipt(core, eid, name, why, J::Null, seq, now); continue; }
            }
            self.ensure(core, &tgt, now);   // stored but not loaded: it loads, it is not created anew
            if !core.docs.contains_key(&tgt) {
                // creation: `<Class>:<key>` of a class the pack owns or imports (a privileged pack: any class)
                if !tgt.contains(':') { continue; }
                // the class the eid names: after a LEADING `namespace::` (`membrane::Thing:k` is a Thing); a `::` later, inside the key, is the key's
                let cls_owned = match tgt.split_once("::") { Some((ns, rest)) if !ns.contains(':') => rest.split(':').next().unwrap_or("").to_string(), _ => tgt.split(':').next().unwrap_or("").to_string() };
                let cls = cls_owned.as_str();
                if !self.is_privileged(pack) {
                    // loud, never silent: the receipt names the entity, the class and the pack (the same `refused` receipt as rule B)
                    if self.owner.get(cls).is_none() {
                        self.receipt(core, eid, name, format!("pack {} can't create {}: no loaded pack declares the class {} (a pack declares a class with a getter or a setter on it; or the pack needs privilege)", pack, tgt, cls), J::Null, seq, now);
                        continue;
                    }
                    if let Err(why) = self.may_write(pack, cls) {
                        self.receipt(core, eid, name, format!("can't create {}: {}", tgt, why), J::Null, seq, now);
                        continue;
                    }
                }
                core.load(tgt.clone(), cls.to_string(), Default::default(), None, now);
                let by = Self::cause_of(core, eid);
                core.born_by.insert(tgt.clone(), by.clone());
                if let Some(u) = self.undo.as_mut() { u.births.push(tgt.clone()); }
                self.out.push(self.born_entry(core, &tgt, cls, &by));
                self.birth(core, &tgt, now, seq);
            }
            if let Err(why) = self.may_write_ent(core, pack, &tgt) {
                self.receipt(core, eid, name, why, J::Null, seq, now);
                continue;
            }
            if tgt == eid && prop == wprop {   // rule 6: own name inside its setter stores directly
                self.last = Some(Ok((tgt.clone(), prop.clone())));
                { let note = nil.clone().map(crate::vm::Note::Null); core.note_why(&(tgt.clone(), prop.clone()), note.as_ref()); core.set_nested(&tgt, prop, nested.clone()); }
                self.emit_unchecked(core, work, &tgt, prop, v.clone(), &format!("direct:{}", name), seq, now);
            } else {
                self.last = Some(Ok((tgt.clone(), prop.clone())));
                { let note = nil.clone().map(crate::vm::Note::Null); core.note_why(&(tgt.clone(), prop.clone()), note.as_ref()); core.set_nested(&tgt, prop, nested.clone()); }
                if handed {
                    // the property holds the addition while its handler runs; a further one of this run joins the one on the way
                    if let Some(d) = core.docs.get_mut(&tgt) { d.props.remove(prop.as_str()); }
                    if let Some(w) = work.iter_mut().find(|w| w.eid == tgt && w.prop == *prop && self.additions.contains(&w.seq)) {
                        w.new = v.clone();
                        if let Some(d) = core.docs.get_mut(&tgt) { d.props.insert(prop.clone(), v.clone()); }
                    } else {
                        self.emit_unchecked(core, work, &tgt, prop, v.clone(), name, seq, now);
                        self.additions.insert(*seq);
                    }
                } else if append {
                    // appends accumulate: one setter run's are one write, and another TRIGGER's join them (a cycle repeats its trigger, and is refused as a loop)
                    let trigger = (eid.to_string(), match &self.key_bind { Some((_, k)) => format!("{wprop}[{k}]"), None => wprop.to_string() });
                    let at = (tgt.clone(), prop.clone());
                    let joins = self.appended.get(&at).map_or(false, |(run, seen)| *run == self.run_no || !seen.contains(&trigger));
                    if joins {
                        self.emit_unchecked(core, work, &tgt, prop, v.clone(), name, seq, now);
                    } else {
                        let refused = self.refusals.len();
                        self.emit(core, work, &tgt, prop, v.clone(), name, seq, now);
                        if self.refusals.len() != refused { return Ok(()); }
                    }
                    let run = self.run_no;
                    let e = self.appended.entry(at).or_default();
                    e.0 = run;
                    e.1.insert(trigger);
                } else {
                    self.emit(core, work, &tgt, prop, v.clone(), name, seq, now);
                }
            }
            if let Some(n) = grant {
                if core.docs.get(&tgt).and_then(|e| e.props.get("privileged")) == Some(&v) { self.note_grant(&n, v == json!(true), &format!("pack:{}:{}", pack, name)); }
            }
        }
        Ok(())
    }

    /// A write, a birth (`prop` "", value `{cls, props}`) or a death (`prop` "", value null) aimed at an entity ANOTHER namespace owns is not made here: with no link up to that namespace the writer is refused in the round (as for any
    /// refused write), else it is kept for the owner's link (`fwd`: the host hands it to the driver that carries it). -> whether it was a foreign id (the caller stops).
    fn forward(&mut self, core: &mut Core, eid: &str, name: &str, tgt: &str, prop: &str, value: J, seq: &mut i64, now: f64) -> bool {
        if !core.is_foreign(tgt) { return false }
        let ns = tgt.split_once("::").map_or("", |x| x.0).to_string();
        if !core.linked.contains(&ns) { self.receipt(core, eid, name, format!("refused: {ns} is not connected: nothing owns {tgt}, the write was not made"), J::Null, seq, now); return true }
        self.fwd.push((tgt.to_string(), prop.to_string(), value, eid.to_string()));
        self.outbox_move(core, eid, 1, seq, now);
        true
    }

    /// `<target> = None`: the mirror of a birth (operator, 2026-11-14). Only a PLAIN None destroys: a reasoned null (`pending:`, `absent:`, ...), an Error or any other value is refused
    /// with a receipt that names it, and nothing is destroyed. It is `<target>.retire = true` once the checks pass (the same ownership rules, the same host removal, a Pack unloads).
    fn kill(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, name: &str, pack: &str, target: &str, value: &str,
            binds: &[(String, crate::vm::Item)], now: f64, seq: &mut i64) {
        let (vars, extra) = scope(eid, binds, now);
        let tgt = match core.eval_target(target, &vars, &extra) {
            Ok(t) => t,
            Err(why) => { self.receipt(core, eid, name, format!("error: {} = {}: {}; nothing was destroyed", target, value, why.strip_prefix("error: ").unwrap_or(&why)), J::Null, seq, now); return; }
        };
        match core.eval_value(value, &vars, &extra) {
            Ok(crate::expr::V::None) => {}
            Ok(crate::expr::V::Nil(r)) => { self.receipt(core, eid, name, format!("refused: {tgt} = {r}: a null that has a reason is not a plain None; nothing was destroyed (write `{tgt} = None` to destroy it)"), J::Null, seq, now); return; }
            Ok(crate::expr::V::Error(r)) => { self.receipt(core, eid, name, format!("refused: {tgt} = {r}: an Error never destroys; nothing was destroyed"), J::Null, seq, now); return; }
            Ok(_) | Err(_) => { self.receipt(core, eid, name, format!("refused: {tgt} = {value}: an entity on the left of `=` takes a constructor (`Class(name: value)`) or a plain `None` (destroy it); nothing was changed"), J::Null, seq, now); return; }
        }
        if self.forward(core, eid, name, &tgt, "", J::Null, seq, now) { return; }   // another namespace's entity: its owner destroys it
        self.ensure(core, &tgt, now);
        if !core.docs.contains_key(&tgt) { return; }      // nothing there: the death of what does not exist is no news
        if let Err(why) = self.may_write_ent(core, pack, &tgt) { self.receipt(core, eid, name, why, J::Null, seq, now); return; }
        self.emit(core, work, &tgt, "retire", json!(true), name, seq, now);
    }

    /// `<target> = Class(name: value, ...)`: the target is the identity. Created by the creation path of a write (the class must be one
    /// the pack owns or imports: refused as a receipt otherwise), its arguments set as its first properties; idempotent (an entity that
    /// exists is not created again, a property that has a value keeps it). A target whose eid prefix is not the class (the class cannot
    /// be read from the eid, e.g. `membrane::Config:...` built as `Voice(...)`) is stamped `parents: ['cls:<class>']`, the ISA
    /// kind-mirror; the entity is the class its eid names (`Config`), as the Python seat made it.
    fn construct(&mut self, core: &mut Core, work: &mut VecDeque<Write>, eid: &str, name: &str, pack: &str, target: &str, value: &str,
                 binds: &[(String, crate::vm::Item)], now: f64, seq: &mut i64) {
        let (vars, extra) = scope(eid, binds, now);
        let tgt = match core.eval_target(target, &vars, &extra) {
            Ok(t) => t,
            Err(why) => { self.receipt(core, eid, name, format!("error: constructor {} = ...: {}; nothing was created", target, why.strip_prefix("error: ").unwrap_or(&why)), J::Null, seq, now); return; }
        };
        let (cls, args) = match core.eval_ctor(value, &vars, &extra) {
            Ok(x) => x,
            Err(why) => { self.receipt(core, eid, name, format!("error: constructor {}: {}; nothing was created", tgt, why), J::Null, seq, now); return; }
        };
        if self.owner.get(&cls).is_none() && !self.is_privileged(pack) {
            self.receipt(core, eid, name, format!("error: constructor {}({}): no pack owns the class {} (a pack owns a class it declares a getter or a setter on)", cls, tgt, cls), J::Null, seq, now);
            return;
        }
        if let Err(why) = self.may_write(pack, &cls) { self.receipt(core, eid, name, why, J::Null, seq, now); return; }
        // another namespace's entity: its owner makes it (the class and the arguments go as `{cls, props}`)
        { let props: serde_json::Map<String, J> = args.iter().cloned().collect(); if self.forward(core, eid, name, &tgt, "", json!({"cls": cls, "props": props}), seq, now) { return; } }
        let mut args = args;
        self.ensure(core, &tgt, now);   // stored but not loaded: it loads, it is not created anew
        // the arguments are writes to properties of the entity's classes: one that no class declares refuses the constructor before anything is made (the receipt is the writer's)
        {
            let tail = tgt.rsplit_once("::").map_or(tgt.as_str(), |(_, r)| r);
            let own = tail.split(':').next().unwrap_or("").to_string();
            let cl: Vec<String> = match core.docs.get(&tgt) {
                Some(e) => e.class_names(),
                None => match args.iter().find(|(k, v)| k == "parents" && !v.is_null()) {
                    Some((_, p)) => { let mut l = vec![own.clone()]; l.extend(crate::vm::parent_names(p)); l }
                    None => if own != cls { vec![own.clone(), cls.clone()] } else { vec![own.clone()] },
                },
            };
            for (k, v) in &args {
                if v.is_null() { continue; }
                if let Some(why) = self.undeclared_in(&cl, &tgt, k, v) { self.receipt(core, eid, name, format!("{why}; nothing was created"), J::Null, seq, now); return; }
            }
        }
        if !core.docs.contains_key(&tgt) {
            // the class the eid names: after a namespace, up to the next colon
            let tail = tgt.rsplit_once("::").map_or(tgt.as_str(), |(_, r)| r);
            let own = tail.split(':').next().unwrap_or("").to_string();
            if let Err(why) = self.may_write(pack, &own) { self.receipt(core, eid, name, why, J::Null, seq, now); return; }
            // the birth default of the class list: the eid's class first, then the constructor's class when it differs (the stamp), then any `parents` argument
            if own != cls && !args.iter().any(|(k, _)| k == "parents") { args.push(("parents".into(), json!([format!("cls:{}", cls.to_lowercase())]))); }
            core.load(tgt.clone(), own.clone(), Default::default(), None, now);
            let by = Self::cause_of(core, eid);
            core.born_by.insert(tgt.clone(), by.clone());
            if let Some(u) = self.undo.as_mut() { u.births.push(tgt.clone()); }
            if let Some(r) = self.rec_writes.as_mut() { r.push((tgt.clone(), "#born".to_string())); }
            self.out.push(self.born_entry(core, &tgt, &own, &by));
            self.birth(core, &tgt, now, seq);
        } else {
            if let Err(why) = self.may_write_ent(core, pack, &tgt) { self.receipt(core, eid, name, why, J::Null, seq, now); return; }
        }
        // a `parents` argument on an entity that has no list yet (its list is the birth default, the eid's class): the eid's class stays first
        if core.docs.get(&tgt).map_or(false, |e| e.props.get("parents").map_or(true, |p| p.is_null())) {
            let own = core.docs.get(&tgt).map(|e| e.cls.clone()).unwrap_or_default();
            for a in args.iter_mut().filter(|(k, _)| k == "parents") {
                let mut m = serde_json::Map::new(); m.insert("parents".into(), a.1.clone());
                a.1 = crate::vm::birth_props(&own, m).remove("parents").unwrap_or(J::Null);
            }
        }
        let kind_stamped = args.iter().any(|(k, _)| k == "parents");
        args.sort_by_key(|(k, _)| k != "parents");   // the class list first: the other arguments are checked against it
        for (prop, v) in args {
            if v.is_null() { continue; }
            if core.docs.get(&tgt).and_then(|e| e.props.get(&prop)).map_or(false, |old| !old.is_null()) { continue; }   // only what is unset
            let grant = tgt.strip_prefix("Pack:").filter(|n| !n.is_empty() && prop == "privileged").map(String::from);
            if grant.is_some() {
                if let Err(why) = self.grant_check(pack) { self.receipt(core, eid, name, why, J::Null, seq, now); continue; }
            }
            self.emit(core, work, &tgt, &prop, v.clone(), name, seq, now);
            if let Some(n) = grant {
                if core.docs.get(&tgt).and_then(|e| e.props.get("privileged")) == Some(&v) { self.note_grant(&n, v == json!(true), &format!("pack:{}:{}", pack, name)); }
            }
        }
        // the kind stamp came after the birth: the getters of the kind (ISA mirror) are computed now, for what was just made
        if kind_stamped { self.birth(core, &tgt, now, seq); }
    }

    /// A write of a driver verb (Store.run, ...: drivers.rs) runs its effect off the engine; the verb's
    /// slot is consumed. Entity scripts and peers never trigger one (a refusal receipt says so).
    fn driver_effect(&mut self, core: &mut Core, work: &mut VecDeque<Write>, w: &Write, now: f64, seq: &mut i64) {
        // `retire = true` on any entity asks the host to remove it (docs/cliffvm.md, "Retiring an entity")
        if w.prop == "retire" && w.new == json!(true) && !self.retired.contains(&w.eid) { self.retired.push(w.eid.clone()); }
        #[cfg(feature = "store")]
        {
            if w.new.is_null() || w.new == json!("") { return; }
            let Some(cls) = core.docs.get(&w.eid).map(|e| e.cls.clone()) else { return };
            if !crate::drivers::VERBS.iter().any(|(c, v)| *c == cls && *v == w.prop) { return; }
            let props = core.docs.get(&w.eid).map(|e| e.props.clone()).unwrap_or_default();
            self.emit_unchecked(core, work, &w.eid, &w.prop.clone(), json!(""), "direct:consumed", seq, now);
            // a declared signature (`VERB Class.verb(args)`, docs/cliffvm.md in membrane): a write that does not match is refused with a receipt that names the argument
            let mut given = None;   // a declared verb's write with no `id` is given one (`<verb>-<n>`): the receipt echoes it
            if let Some(sig) = self.packs.values().flat_map(|p| p.verbs.iter()).find(|v| v.cls == cls && v.verb == w.prop) {
                if w.new.is_object() && w.new.get("id").map_or(true, |i| i.is_null()) {
                    let mut n = w.new.clone();
                    n["id"] = json!(format!("{}-{}", w.prop, *seq));
                    given = Some(n);
                }
                if let Err(why) = check_verb(sig, given.as_ref().unwrap_or(&w.new), core) {
                    let id = given.as_ref().unwrap_or(&w.new).get("id").cloned().unwrap_or(J::Null);
                    let rec = json!({"id": id, "status": "error", "rc": 2, "head": format!("refused: {why}")});
                    self.emit_unchecked(core, work, &w.eid, &format!("{}_result", w.prop), rec, "driver:refused", seq, now);
                    return;
                }
            }
            if w.writer.starts_with("script:") || w.writer.starts_with("peer") {
                let id = w.new.get("id").cloned().unwrap_or(J::Null);
                let rec = json!({"id": id, "status": "error", "rc": 2, "head": "refused: entity scripts and peers don't run effects"});
                self.emit_unchecked(core, work, &w.eid, &format!("{}_result", w.prop), rec, "driver:refused", seq, now);
                return;
            }
            if let Some(st) = &core.store { crate::drivers::effect(st, &w.eid, &cls, &w.prop, given.as_ref().unwrap_or(&w.new), &props); }
        }
        #[cfg(not(feature = "store"))]
        { let _ = (core, work, w, now, seq); }
    }

    /// The clock input: Wait.due is a getter on the clock (status armed and clock - armed_since >= every_s).
    pub fn tick(&mut self, core: &mut Core, host: &dyn Host, now: f64, seq: &mut i64) {
        if self.has_getter("Wait", "due") {
            self.sync(core, now, seq);
            self.mark(CLOCK, "");
            self.new_round();
            self.run(core, host, VecDeque::new(), now, seq);
            return;
        }
        let mut ws: Vec<String> = core.docs.iter().filter(|(_, e)| e.cls == "Wait").map(|(k, _)| k.clone()).collect();
        ws.sort();
        for w in ws {
            let due = matches!(core.eval_json("this.status == 'armed' and clock - (this.last_check_ts or this.armed_since or this.armed_ts or clock) >= (this.every_s or 10)", &me(&w), &[("clock", json!(now))]), Ok(J::Bool(true)));
            let was = core.docs.get(&w).and_then(|e| e.props.get("due")) == Some(&json!(true));
            if due != was {
                *seq += 1;
                let wr = Write { eid: w.clone(), prop: "due".into(), new: json!(due), old: J::Null, writer: "field:due".into(), chain: json!({}), seq: *seq };
                self.out.push(json!({"eid": wr.eid, "prop": wr.prop, "new": wr.new, "writer": wr.writer}));
                core.hear(wr.clone(), None, now);
                self.react(core, host, wr, now, seq);
            }
        }
    }
}

#[cfg(feature = "alloc-stats")]
impl Fields {
    /// The memory breakdown (alloc-stats): the sizes of the field's side tables.
    pub fn mem_sizes(&self) -> Vec<crate::alloc_stats::Size> {
        use crate::alloc_stats::{jsize, Size};
        let mut v: Vec<Size> = vec![];
        v.push(("fields.out".into(), self.out.len() as u64, self.out.iter().map(jsize).sum()));
        v.push(("fields.calls+method_calls".into(), (self.calls.len() + self.method_calls.len()) as u64, self.calls.iter().chain(self.method_calls.iter()).map(jsize).sum()));
        v.push(("fields.deps".into(), self.deps.len() as u64, self.deps.iter().map(|((a, b), s)| (a.len() + b.len() + 64) as u64 + s.iter().map(|(e, _)| e.len() as u64 + 40).sum::<u64>()).sum()));
        v.push(("fields.reads".into(), self.reads.values().map(|m| m.len() as u64).sum(), self.reads.iter().map(|(e, m)| e.len() as u64 + 64 + m.values().map(|l| 48 + l.iter().map(|(a, b)| (a.len() + b.len() + 48) as u64).sum::<u64>()).sum::<u64>()).sum()));
        v.push(("fields.dirty".into(), self.dirty.len() as u64, self.dirty.iter().map(|(_, e, _)| e.len() as u64 + 48).sum()));
        v.push(("fields.known".into(), self.known.len() as u64, self.known.iter().map(|e| e.len() as u64 + 40).sum()));
        v.push(("fields.layer_of".into(), self.layer_of.values().map(|m| m.len() as u64).sum(), 0));
        v.push(("fields.visited+claimed".into(), (self.visited.len() + self.claimed.len()) as u64, 0));
        v.push(("fields.accepted".into(), self.accepted.len() as u64, self.accepted.values().map(jsize).sum()));
        v.push(("fields.refusals".into(), self.refusals.len() as u64, self.refusals.iter().map(jsize).sum()));
        v
    }
}

/// Does the object written on a declared verb match its signature? (`VERB` lines, docs/cliffvm.md in membrane.) `id` is the receipt's and is never declared.
/// whether a value has the declared type (a verb argument's or a property's)
/// Why a JSON value is not a `ref of <t>`: not a text that splits as `Entity:id.prop`, or the property it names holds a value of another type right now (a target that is not loaded, or has no value yet, is accepted).
fn ref_refusal(t: &crate::syntax::VerbType, v: &J, core: &Core) -> Option<String> {
    let Some(text) = v.as_str() else { return Some(format!("{v} is not a reference: a reference is the text `Entity:id.prop`")); };
    let (id, prop) = match crate::expr::parse_ref(text) { Ok(x) => x, Err(e) => return Some(e) };
    let held = core.docs.get(&id).and_then(|e| e.props.get(&prop)).filter(|x| !x.is_null())?;
    if value_fits(t, held, core) { None } else { Some(format!("`{text}` holds a value that is not {}: {held}", t.name())) }
}

fn value_fits(t: &crate::syntax::VerbType, v: &J, core: &Core) -> bool {
    use crate::syntax::VerbType;
    match t {
        VerbType::Text => v.is_string(),
        VerbType::Number => v.is_number(),
        VerbType::Bool => v.is_boolean(),
        VerbType::Object => v.is_object(),
        VerbType::Any => true,
        VerbType::Ref(t) => ref_refusal(t, v, core).is_none(),
        VerbType::List(i) => v.as_array().map_or(false, |a| a.iter().all(|x| value_fits(i, x, core))),
        VerbType::Class(c) => v.as_str().and_then(|id| core.docs.get(id)).map_or(false, |e| {
            c == "Entity" || e.cls == *c || e.props.get("parents").and_then(|p| p.as_array()).map_or(false, |p| p.iter().any(|x| x.as_str() == Some(&format!("cls:{c}"))))
        }),
    }
}

fn check_verb(sig: &crate::syntax::VerbSig, new: &J, core: &Core) -> Result<(), String> {
    use crate::syntax::VerbType;
    let o = new.as_object().ok_or_else(|| "the value is not an object".to_string())?;
    for k in o.keys() {
        // `id` is the receipt's; `why` and `context` are the reasoning every model tool carries: the drivers ignore them
        if !matches!(k.as_str(), "id" | "why" | "context") && !sig.args.iter().any(|a| &a.name == k) { return Err(format!("unknown argument `{k}`")); }
    }
    let fits = value_fits;
    for a in &sig.args {
        match o.get(&a.name).filter(|v| !v.is_null()) {
            None if a.required => return Err(format!("missing the argument `{}`", a.name)),
            None => {}
            Some(v) if fits(&a.ty, v, core) => {}
            Some(_) => return Err(match &a.ty {
                VerbType::Class(c) => format!("`{}` is not an existing {c}", a.name),
                t => format!("`{}` is not {}{}", a.name, if matches!(t, VerbType::Text) { "" } else if matches!(t, VerbType::Object) { "an " } else { "a " }, t.name()),
            }),
        }
    }
    Ok(())
}
