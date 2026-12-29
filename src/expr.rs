//! The cliffhanger expression language (ch.py `_parse` / `_ev`), native.
//!
//! A small safe subset of Python expressions: constants, names, lists/tuples, dicts with literal
//! string keys, `x.attr` on entities, + - * /, unary - and not, and/or, comparisons (== != < <= > >=
//! in, not in), and calls of the built-ins. Semantics follow Python's (truthiness, int vs float, a
//! comparison that would raise TypeError is false, and/or return an operand).
//!
//! Blocks (operator, 2026-11-12): `parse_block` reads a getter's body, lines separated by `\n`: `name = expr` lines define
//! LOCALS (visible to the later lines of the block only, never stored), the last line is the value; a parenthesised block
//! `(a = 1\n a + 1)` is one arm of a folded getter. ch.py's 64-node / 400-character caps are intentionally NOT kept: an
//! evaluation has a step budget instead (`Budget`), a reasoned null when it runs out.

use std::collections::HashMap;
use std::sync::Arc as Rc;

pub const VEC_MAX: usize = 8192;
/// The parser's nesting depth and the evaluator's (stack safety, not a size cap: a chain of `a + b + c ...` is flat).
const NEST_MAX: usize = 64;
const EVAL_DEPTH_MAX: usize = 256;

// ---- the evaluation budget -------------------------------------------------------------------------------------------

/// Steps an evaluation may take before it is a reasoned null (`error: budget exceeded (N steps)`). A THRESHOLD the operator
/// still has to approve. Overridden by the env MEMBRANE_EVAL_BUDGET. All accounting lives in `Budget`.
pub const DEFAULT_EVAL_BUDGET: u64 = 100_000;

thread_local! { static BUDGET_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }

/// Pin the budget on this thread (tests); None goes back to the env / default.
pub fn set_eval_budget(n: Option<u64>) { BUDGET_OVERRIDE.with(|o| o.set(n)); }

/// The budget an evaluation starts with: the thread's override, else MEMBRANE_EVAL_BUDGET, else the default.
pub fn eval_budget() -> u64 {
    if let Some(n) = BUDGET_OVERRIDE.with(|o| o.get()) { return n; }
    static ENV: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("MEMBRANE_EVAL_BUDGET").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|n| *n > 0).unwrap_or(DEFAULT_EVAL_BUDGET))
}

/// The FORMER self-time allowance of one evaluation, in ms (a dial, overridden by the env MEMBRANE_EVAL_TIME_MS). Since 2026-11-13 it limits
/// NOTHING (the one limit that changes a value is the step budget, which is deterministic): it is the threshold above which `stats.rs`
/// counts an evaluation as `slow`.
pub const DEFAULT_EVAL_TIME_MS: u64 = 10;

/// A monotonic clock in nanoseconds (it times the evaluations for `stats.rs`, and never decides a value). Injectable (`set_clock`), so a test needs no sleep.
pub type ClockFn = fn() -> u64;

thread_local! {
    static TIME_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static CLOCK_OVERRIDE: std::cell::Cell<Option<ClockFn>> = const { std::cell::Cell::new(None) };
    /// nanoseconds this thread has spent WAITING in host calls (`waiting`), summed; an evaluation subtracts what grew during it
    static WAITED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Pin the slow threshold on this thread (tests); None goes back to the env / default.
pub fn set_eval_time_ms(n: Option<u64>) { TIME_OVERRIDE.with(|o| o.set(n)); }
/// Inject the clock on this thread (tests); None goes back to the real one.
pub fn set_clock(c: Option<ClockFn>) { CLOCK_OVERRIDE.with(|o| o.set(c)); }

/// The slow threshold (the former allowance): the thread's override, else MEMBRANE_EVAL_TIME_MS, else the default.
pub fn eval_time_ms() -> u64 {
    if let Some(n) = TIME_OVERRIDE.with(|o| o.get()) { return n; }
    static ENV: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("MEMBRANE_EVAL_TIME_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|n| *n > 0).unwrap_or(DEFAULT_EVAL_TIME_MS))
}

/// The browser build: std's Instant panics on wasm32-unknown-unknown, so the clock is the host's `Date.now` (milliseconds,
/// which is all a 10 ms threshold needs; the same import works in a page, a worker and Node).
#[cfg(all(target_arch = "wasm32", feature = "wasm"))]
fn real_clock() -> u64 {
    #[wasm_bindgen::prelude::wasm_bindgen]
    extern "C" {
        #[wasm_bindgen::prelude::wasm_bindgen(js_namespace = Date, js_name = now)]
        fn date_now() -> f64;
    }
    (date_now() * 1_000_000.0) as u64
}
#[cfg(not(all(target_arch = "wasm32", feature = "wasm")))]
fn real_clock() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}
fn now_ns() -> u64 { match CLOCK_OVERRIDE.with(|o| o.get()) { Some(c) => c(), None => real_clock() } }

/// The evaluation clock in ns (the override a test installed, else the real one): `stats.rs` times with it.
pub fn clock_ns() -> u64 { now_ns() }
/// The ns this thread has spent waiting in host calls so far (`waiting`).
pub fn waited_ns() -> u64 { WAITED.with(|w| w.get()) }

/// Run a host call that may WAIT on I/O: the time it takes is not the evaluation's self-time.
pub fn waiting<T>(f: impl FnOnce() -> T) -> T {
    let t0 = now_ns();
    let r = f();
    let d = now_ns().saturating_sub(t0);
    WAITED.with(|w| w.set(w.get().saturating_add(d)));
    r
}

/// The one place an evaluation's cost is counted: `charge` a step, ask if it is `exceeded`, say the `reason`. Steps only: the clock
/// never decides a value (the same getter on the same data gives the same result on any machine, in any build).
/// A native builtin's own cost is not counted: a call is one step however large its input.
#[derive(Debug)]
pub struct Budget { used: u64, limit: u64 }

impl Budget {
    pub fn new() -> Budget { Budget { used: 0, limit: eval_budget() } }
    pub fn charge(&mut self, n: u64) -> Result<(), Err> {
        self.used = self.used.saturating_add(n);
        if self.exceeded() { return Err(self.reason()); }
        Ok(())
    }
    pub fn used(&self) -> u64 { self.used }
    pub fn exceeded(&self) -> bool { self.used > self.limit }
    pub fn reason(&self) -> Err { format!("budget exceeded ({} steps)", self.limit) }
}

/// What one evaluation carries: its budget, its depth, and (when asked) the locals it bound, in order.
struct Meter { b: Budget, depth: usize, locals: Option<Vec<(String, V)>> }


/// WHY a value is null or an Error (#1143): a text, or an entity. The engine's own reasons are entities of four classes (`Pending`, `Absent`, `Refused`, `Collected`), so a pack
/// asks `why(x).cls == 'Refused'` instead of matching text; a pack's own `None('...')` and `Error('...')` stay text, and `None(<entity>)` / `Error(<entity>)` keep the entity.
/// An engine reason is a SYNTHETIC entity: its id is `<Class>:<detail>` (equal reasons are the same entity), it has no row and costs no more than the text did; it answers
/// `cls`, `text` (the reason as text, `<class lowercase>: <detail>`) and nothing else (`reason_attr`).
#[derive(Clone, Debug, PartialEq)]
pub enum Reason { Text(String), Ent(String) }
/// The classes of the engine's own reasons.
pub const REASON_CLASSES: [&str; 4] = ["Pending", "Absent", "Refused", "Collected"];
impl Reason {
    /// An engine reason: `Pending:<detail>` and so on (the class must be one of `REASON_CLASSES`).
    pub fn engine(class: &str, detail: impl AsRef<str>) -> Reason { debug_assert!(REASON_CLASSES.contains(&class)); Reason::Ent(format!("{class}:{}", detail.as_ref())) }
    pub fn pending(detail: impl AsRef<str>) -> Reason { Reason::engine("Pending", detail) }
    pub fn absent(detail: impl AsRef<str>) -> Reason { Reason::engine("Absent", detail) }
    pub fn refused(detail: impl AsRef<str>) -> Reason { Reason::engine("Refused", detail) }
    pub fn collected(detail: impl AsRef<str>) -> Reason { Reason::engine("Collected", detail) }
    /// The reason as text: a text as it is, an engine reason as `<class lowercase>: <detail>` (the text it always had), another entity as its id.
    pub fn text(&self) -> String { match self { Reason::Text(t) => t.clone(), Reason::Ent(e) => reason_text(e).unwrap_or_else(|| e.clone()) } }
    /// The reason as a value: `why(x)` gives this (a text, or the entity).
    pub fn value(&self) -> V { match self { Reason::Text(t) => V::Str(t.clone()), Reason::Ent(e) => V::Ent(e.clone()) } }
    /// A value as a reason: an entity stays one, anything else is its text.
    pub fn of(v: &V) -> Reason { match v { V::Ent(e) => Reason::Ent(e.clone()), v => Reason::Text(py_str(v)) } }
    /// Stored form (the `failed` map of an entity is JSON): a text is a JSON text, an entity is `{"$ent": id}`.
    pub fn to_json(&self) -> serde_json::Value { match self { Reason::Text(t) => serde_json::Value::String(t.clone()), Reason::Ent(e) => serde_json::json!({"$ent": e}) } }
    pub fn from_json(j: &serde_json::Value) -> Option<Reason> {
        match j { serde_json::Value::String(t) => Some(Reason::Text(t.clone())), serde_json::Value::Object(o) => o.get("$ent").and_then(|e| e.as_str()).map(|e| Reason::Ent(e.to_string())), _ => None }
    }
}
/// A reason is equal to a text when its text is (an engine reason by its `text()`).
impl PartialEq<str> for Reason { fn eq(&self, o: &str) -> bool { self.text() == o } }
impl PartialEq<&str> for Reason { fn eq(&self, o: &&str) -> bool { self.text() == *o } }
impl From<String> for Reason { fn from(t: String) -> Reason { Reason::Text(t) } }
impl From<&str> for Reason { fn from(t: &str) -> Reason { Reason::Text(t.to_string()) } }
impl std::fmt::Display for Reason { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.text()) } }
/// The class of an engine reason's id (`Refused:boom` is a `Refused`), None for any other id.
pub fn reason_class(eid: &str) -> Option<&'static str> { let (c, _) = eid.split_once(':')?; REASON_CLASSES.iter().find(|k| **k == c).copied() }
/// An engine reason's text: `Refused:boom` is `refused: boom`.
pub fn reason_text(eid: &str) -> Option<String> { let c = reason_class(eid)?; Some(format!("{}: {}", c.to_lowercase(), &eid[c.len() + 1..])) }
/// An engine reason as the text it always was (None for any other value).
pub fn reason_as_text(v: &V) -> Option<V> { match v { V::Ent(e) => reason_text(e).map(V::Str), _ => None } }
/// What a synthetic reason entity answers to a read: its class and its text; any other property is not there.
pub fn reason_attr(eid: &str, attr: &str) -> Option<V> {
    let c = reason_class(eid)?;
    Some(match attr { "eid" => V::Str(eid.to_string()), "cls" => V::Str(c.to_string()), "text" => V::Str(reason_text(eid)?), _ => V::absent(format!("{eid}.{attr}")) })
}
#[derive(Clone, Debug)]
pub enum V {
    None,
    /// A null that says why: `pending: read(/a)`, `error: ...`, `absent ...` (nulls propagate like SQL's; operator 2026-11-12)
    Nil(Reason),
    /// A FAILURE (#1143, docs/c1f-error.md): carries its reason, the remedy being part of the text. Not a null: `x == None` is False for it, it
    /// propagates through every operation that uses it, and `x is Error` is the test. Stored, it is a plain null (the kind lives in `Core.why`).
    Error(Reason),
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<V>),
    Dict(Vec<(String, V)>),
    Ent(String),
    /// A REFERENCE to a property (entity, property): made by `ref(<path>)`, never read as a value. Not stored (to_json refuses it).
    Ref(String, String),
}

impl V {
    /// A null that says why (a text, or a `Reason`).
    pub fn nil(r: impl Into<Reason>) -> V { V::Nil(r.into()) }
    /// A failure with its reason.
    pub fn err(r: impl Into<Reason>) -> V { V::Error(r.into()) }
    /// The engine's own reasoned nulls (entities of the classes `Pending`, `Absent`, `Refused`, `Collected`).
    pub fn pending(detail: impl AsRef<str>) -> V { V::Nil(Reason::pending(detail)) }
    pub fn absent(detail: impl AsRef<str>) -> V { V::Nil(Reason::absent(detail)) }
    pub fn refused(detail: impl AsRef<str>) -> V { V::Nil(Reason::refused(detail)) }
    pub fn collected(detail: impl AsRef<str>) -> V { V::Nil(Reason::collected(detail)) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op { Add, Sub, Mul, Div }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmp { Eq, Ne, Lt, Le, Gt, Ge, In, NotIn }

#[derive(Debug)]
pub enum Node {
    Const(V),
    Name(String),
    List(Vec<Node>),
    Dict(Vec<(String, Node)>),
    Attr(Box<Node>, String),
    /// `base[index]`: a list by position, a dict by key, an entity by property name (a miss is None)
    Index(Box<Node>, Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    Neg(Box<Node>),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
    Compare(Box<Node>, Vec<(Cmp, Node)>),
    Call(String, Vec<Node>),
    /// `[elt for var in iter if cond]` (#994 getters: a computed value over other entities)
    Comp(Box<Node>, String, Box<Node>, Option<Box<Node>>),
    /// `a if cond else b` (then, cond, else)
    If(Box<Node>, Box<Node>, Box<Node>),
    /// `x is Kind`, `x is (A, B)` (every name must match), `x is not Kind`: the kind names are not evaluated (names, negated)
    Is(Box<Node>, Vec<String>, bool),
    /// a block's local: `name = value` then the rest of the block, where `name` is bound
    Let(String, Box<Node>, Box<Node>),
    /// an unquoted entity literal: `Goal:board`, `membrane::Chat:message[id]:response` (its text, with each `[key]` evaluated and
    /// appended as `:<key>`)
    Ent(Vec<EntPart>),
    /// `${expr}`: the entity whose id is the value of `expr` (a text); `[name]` and `.name` after it read a property (#1143)
    Dyn(Box<Node>),
    /// `Class(name: value, ...)`: a constructor (named arguments only). It means something only as the right of `<entity> = ...`,
    /// where the entity on the left is its identity (fields.rs); anywhere else it is a reasoned error.
    Ctor(String, Vec<(String, Node)>),
    /// `match (a:Class)-[:prop]->(b) where ... return ... order by ... skip n limit n` (#1143): a Cypher-shaped pattern over the graph the language already reads
    Match(Box<MatchSpec>),
}

/// A piece of an entity literal: text as written (`membrane::Chat:message`, `:response`), or a `[key]` to evaluate.
/// One node of a `match` pattern, in the order it is bound: where its candidates come from.
#[derive(Debug)]
struct MStep { var: String, label: Option<String>, via: MVia }
#[derive(Debug)]
enum MVia { Class, Fwd(usize, String), Back(usize, String) }
#[derive(Debug)]
pub struct MatchSpec { steps: Vec<MStep>, cond: Option<Node>, items: Vec<(String, MItem)>, distinct: bool, order: Vec<(MOrd, bool)>, skip: usize, limit: Option<usize> }
/// A return item: a value, or an aggregate over the rows (`count`, `sum`, `avg`, `min`, `max`, `collect`; `distinct`; `count(*)` has no argument). With an aggregate, the plain items are the groups.
#[derive(Debug)]
enum MItem { Plain(Node), Agg(AggKind, bool, Option<Node>) }
#[derive(Clone, Copy, Debug, PartialEq)]
enum AggKind { Count, Sum, Avg, Min, Max, Collect }
/// `order by`: an expression read per row, or a returned column (by its name or its text).
#[derive(Debug)]
enum MOrd { Expr(Node), Col(usize) }

#[derive(Debug)]
pub enum EntPart { Lit(String), Key(Node) }

impl Node {
    /// The children, taken out (what `Drop` walks with a stack, so a deep expression never overflows it).
    fn take_children(&mut self, out: &mut Vec<Node>) {
        let mut b = |x: &mut Box<Node>| out.push(std::mem::replace(&mut **x, Node::Const(V::None)));
        match self {
            Node::Const(_) | Node::Name(_) => {}
            Node::List(v) | Node::And(v) | Node::Or(v) | Node::Call(_, v) => out.extend(v.drain(..)),
            Node::Dict(v) => out.extend(v.drain(..).map(|(_, n)| n)),
            Node::Dyn(a) | Node::Attr(a, _) | Node::Neg(a) | Node::Not(a) | Node::Is(a, _, _) => b(a),
            Node::Index(a, c) | Node::Bin(_, a, c) | Node::Let(_, a, c) => { b(a); b(c); }
            Node::Compare(a, ops) => { b(a); out.extend(ops.drain(..).map(|(_, n)| n)); }
            Node::Comp(e, _, i, c) => { b(e); b(i); if let Some(c) = c { b(c); } }
            Node::If(a, c, d) => { b(a); b(c); b(d); }
            Node::Ent(parts) => for p in parts.drain(..) { if let EntPart::Key(n) = p { out.push(n); } },
            Node::Ctor(_, args) => out.extend(args.drain(..).map(|(_, n)| n)),
            Node::Match(sp) => { if let Some(c) = sp.cond.take() { out.push(c); } for (_, it) in sp.items.drain(..) { match it { MItem::Plain(n) => out.push(n), MItem::Agg(_, _, Some(n)) => out.push(n), _ => {} } } for (o, _) in sp.order.drain(..) { if let MOrd::Expr(n) = o { out.push(n); } } }
        }
    }
}

impl Node {
    /// The class names the expression names (#1143, definitions exposed as entities): a constructor `Class(...)`, `x is Class`, a `match (a:Class)` label, an entity literal `Class:id`,
    /// and the text given as the class to `instances`, `ordered`, `by_value`, `count_by`. In order of first sight, no duplicates.
    pub fn classes(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let mut stack: Vec<&Node> = vec![self];
        let mut add = |c: &str, out: &mut Vec<String>| { if !c.is_empty() && !out.iter().any(|o| o == c) { out.push(c.to_string()); } };
        while let Some(n) = stack.pop() {
            match n {
                Node::Const(_) | Node::Name(_) => {}
                Node::List(v) | Node::And(v) | Node::Or(v) => stack.extend(v.iter().rev()),
                Node::Call(f, v) => {
                    if matches!(f.as_str(), "instances" | "ordered" | "by_value" | "count_by") { if let Some(Node::Const(V::Str(c))) = v.first() { add(c, &mut out); } }
                    stack.extend(v.iter().rev());
                }
                Node::Dict(v) => stack.extend(v.iter().rev().map(|(_, n)| n)),
                Node::Dyn(a) | Node::Attr(a, _) | Node::Neg(a) | Node::Not(a) => stack.push(a),
                Node::Is(a, names, _) => { for c in names { add(c, &mut out); } stack.push(a); }
                Node::Index(a, c) | Node::Bin(_, a, c) | Node::Let(_, a, c) => { stack.push(c); stack.push(a); }
                Node::Compare(a, ops) => { stack.extend(ops.iter().rev().map(|(_, n)| n)); stack.push(a); }
                Node::Comp(e, _, i, c) => { if let Some(c) = c { stack.push(c); } stack.push(i); stack.push(e); }
                Node::If(a, c, d) => { stack.push(d); stack.push(c); stack.push(a); }
                Node::Ent(parts) => {
                    if let Some(EntPart::Lit(t)) = parts.first() { if t.contains(':') { add(&crate::vm::class_of_eid(t), &mut out); } }
                    for p in parts.iter().rev() { if let EntPart::Key(n) = p { stack.push(n); } }
                }
                Node::Ctor(c, args) => { add(c, &mut out); stack.extend(args.iter().rev().map(|(_, n)| n)); }
                Node::Match(sp) => {
                    for st in &sp.steps { if let Some(l) = &st.label { add(l, &mut out); } }
                    if let Some(c) = &sp.cond { stack.push(c); }
                    for (_, it) in &sp.items { match it { MItem::Plain(n) | MItem::Agg(_, _, Some(n)) => stack.push(n), _ => {} } }
                    for (o, _) in &sp.order { if let MOrd::Expr(n) = o { stack.push(n); } }
                }
            }
        }
        out
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let mut stack: Vec<Node> = vec![];
        self.take_children(&mut stack);
        while let Some(mut n) = stack.pop() { n.take_children(&mut stack); }
    }
}

pub type Err = String;

// ---- tokens -------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Int(i64), Float(f64), Str(String), Name(String), P(&'static str), End,
    /// an unquoted entity literal's text: `Goal:board`, `membrane::Config:voice:in` (a name, then `:segment`s, directly joined)
    Ent(String),
    /// `:name` directly after a `]`: the path of an entity literal continuing after a `[key]`
    Seg(String),
}

fn name_char(c: Option<&char>) -> bool { c.map_or(false, |c| c.is_alphanumeric() || *c == '_') }

fn lex(s: &str, block: bool) -> Result<Vec<Tok>, Err> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' && block { out.push(Tok::P(";")); i += 1; continue; }
        if ch.is_whitespace() { i += 1; continue; }
        if ch.is_ascii_digit() || (ch == '.' && i + 1 < c.len() && c[i + 1].is_ascii_digit()) {
            let st = i;
            let mut float = false;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '_') { i += 1; }
            if i < c.len() && c[i] == '.' { float = true; i += 1; while i < c.len() && c[i].is_ascii_digit() { i += 1; } }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let save = i;
                i += 1;
                if i < c.len() && (c[i] == '+' || c[i] == '-') { i += 1; }
                if i < c.len() && c[i].is_ascii_digit() { float = true; while i < c.len() && c[i].is_ascii_digit() { i += 1; } } else { i = save; }
            }
            let txt: String = c[st..i].iter().filter(|x| **x != '_').collect();
            if i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') { return Err(format!("not an expression: bad number near {:?}", txt)); }
            if float {
                out.push(Tok::Float(txt.parse::<f64>().map_err(|e| e.to_string())?));
            } else {
                match txt.parse::<i64>() { Ok(v) => out.push(Tok::Int(v)), Err(_) => return Err("an integer too large".into()) }
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            let q = ch;
            i += 1;
            let mut sb = String::new();
            loop {
                if i >= c.len() { return Err("not an expression: unterminated string".into()); }
                let d = c[i];
                if d == q { i += 1; break; }
                if d == '\\' && i + 1 < c.len() {
                    let e = c[i + 1];
                    let esc = match e { 'n' => Some('\n'), 't' => Some('\t'), 'r' => Some('\r'), '0' => Some('\0'), '\\' => Some('\\'), '\'' => Some('\''), '"' => Some('"'), _ => None };
                    match esc { Some(x) => sb.push(x), None => { sb.push('\\'); sb.push(e); } }
                    i += 2;
                    continue;
                }
                if d == '\n' { return Err("not an expression: newline in a string".into()); }
                sb.push(d);
                i += 1;
            }
            out.push(Tok::Str(sb));
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') { i += 1; }
            let first: String = c[st..i].iter().collect();
            // an entity literal: `name::ns...` / `name:seg:seg`, a colon DIRECTLY followed by a name character (a segment may be a word
            // that is an operator elsewhere). Not after a dot (`this.x`), and never starting with a keyword or constant.
            let starts = !(st > 0 && c[st - 1] == '.') && !KEYWORDS.contains(&first.as_str()) && !["True", "False", "None"].contains(&first.as_str());
            if starts && i < c.len() && c[i] == ':' && (name_char(c.get(i + 1)) || (c.get(i + 1) == Some(&':') && name_char(c.get(i + 2)))) {
                let mut text = first;
                let mut single = false;
                loop {
                    if !single && c.get(i) == Some(&':') && c.get(i + 1) == Some(&':') && name_char(c.get(i + 2)) && !text.contains(':') { text.push_str("::"); i += 2; }
                    else if c.get(i) == Some(&':') && name_char(c.get(i + 1)) { text.push(':'); i += 1; single = true; }
                    else { break; }
                    while i < c.len() && name_char(Some(&c[i])) { text.push(c[i]); i += 1; }
                }
                out.push(Tok::Ent(text));
                continue;
            }
            out.push(Tok::Name(first));
            continue;
        }
        if ch == ':' && i > 0 && c[i - 1] == ']' && name_char(c.get(i + 1)) {
            let mut text = String::new();
            while c.get(i) == Some(&':') && name_char(c.get(i + 1)) {
                text.push(':'); i += 1;
                while i < c.len() && name_char(Some(&c[i])) { text.push(c[i]); i += 1; }
            }
            out.push(Tok::Seg(text));
            continue;
        }
        if ch == '$' && c.get(i + 1) == Some(&'{') { out.push(Tok::P("${")); i += 2; continue; }
        let two: String = c[i..(i + 2).min(c.len())].iter().collect();
        let p: Option<&'static str> = match two.as_str() {
            "==" => Some("=="), "!=" => Some("!="), "<=" => Some("<="), ">=" => Some(">="), "**" => Some("**"), "//" => Some("//"),
            _ => None,
        };
        if let Some(p) = p { out.push(Tok::P(p)); i += 2; continue; }
        let p: &'static str = match ch {
            '+' => "+", '-' => "-", '*' => "*", '/' => "/", '(' => "(", ')' => ")", '[' => "[", ']' => "]",
            '{' => "{", '}' => "}", ',' => ",", ':' => ":", '.' => ".", '<' => "<", '>' => ">", '%' => "%",
            '=' => "=", '~' => "~", '&' => "&", '|' => "|", '^' => "^", '@' => "@",
            _ => return Err(format!("not an expression: unexpected {:?}", ch)),
        };
        out.push(Tok::P(p));
        i += 1;
    }
    out.push(Tok::End);
    Ok(out)
}

// ---- parser (Python's precedence) -------------------------------------------------------------

struct P { t: Vec<Tok>, i: usize, depth: usize, block: bool, in_match: bool }

const IS_NAMES: &str = "`is` takes a kind or class name (Error, Int, Float, Num, Text, Bool, List, Dict, or a class like Trip), or a list of them: `x is (Trip, Place)`";
const IS_CHAIN: &str = "not allowed in an expression: `is` cannot chain with another comparison (write `(a == b) is Error`, or use `and`)";
/// The kinds a VALUE can be, as `is` spells them (the casts' spellings, and `Error`); every other name on the right of `is` is a class.
/// `Num` is the kind Int and Float extend: an Int is also a Num, a Float is also a Num.
const VALUE_KINDS: &[&str] = &["Int", "Float", "Num", "Text", "Bool", "List", "Dict", "Error"];
/// may these two value kinds both hold for one value? (the same kind, or Num with Int / Float)
/// `Error` is also a CLASS (the root pack's): an entity can be `(Command, Error)`, so it lists with a class name (not with another value kind).
fn kinds_compatible(a: &str, b: &str) -> bool { a == b || (a == "Error" && !VALUE_KINDS.contains(&b)) || (b == "Error" && !VALUE_KINDS.contains(&a)) || (a == "Num" && matches!(b, "Int" | "Float")) || (b == "Num" && matches!(a, "Int" | "Float")) }

/// Names a local may not take: the builtins and host functions, `this`/`x`/`clock`, the constants and the pronouns.
/// (keep in step with `call`: a test reads its arms)
pub const RESERVED: &[&str] = &[
    "Int", "Float", "Num", "Text", "Bool", "List", "Dict", "Error", "None", "True", "False", "this", "x", "clock",
    "dot", "norm", "distance", "unit", "abs", "min", "max", "len", "bytes", "lower", "strip", "replace", "startswith", "endswith", "lines", "words", "spans",
    "join", "head", "tail", "sort_by", "unspeak", "before", "after", "pluck", "distinct", "group_by", "concat", "fit", "clip", "ago",
    "plain", "num", "py_to_c1f", "c1f_to_py", "py_error", "epoch", "localtime", "json", "str", "referencing", "why", "time", "ref",
    "instances", "jsonl", "listdir", "read", "sql", "stat", "recall", "rerank", "pronoun", "near", "vsum", "fold", "log", "exp", "cron_next", "vmean", "keys", "meta", "reads", "structure", "eval", "changes", "ordered", "by_value", "count_by", "dict", "split",
    "it", "that", "they", "them", "these", "those", "he", "him", "she", "her",
    "and", "or", "not", "in", "is", "if", "else", "lambda", "for", "await", "yield",
];

const KEYWORDS: &[&str] = &["and", "or", "not", "in", "is", "if", "else", "lambda", "for", "await", "yield"];

impl P {
    fn peek(&self) -> &Tok { &self.t[self.i] }
    fn next(&mut self) -> Tok { let t = self.t[self.i].clone(); if self.i + 1 < self.t.len() { self.i += 1; } t }
    fn is_p(&self, p: &str) -> bool { matches!(self.peek(), Tok::P(x) if *x == p) }
    fn is_kw(&self, k: &str) -> bool { matches!(self.peek(), Tok::Name(x) if x == k) }
    fn expect(&mut self, p: &str) -> Result<(), Err> {
        if self.is_p(p) { self.next(); Ok(()) } else { Err(format!("not an expression: expected {:?}", p)) }
    }
    fn nest(&mut self) -> Result<(), Err> {
        self.depth += 1;
        if self.depth > NEST_MAX { Err(format!("not an expression: nested more than {} deep", NEST_MAX)) } else { Ok(()) }
    }

    fn expr(&mut self) -> Result<Node, Err> {
        self.nest()?;
        let r = self.expr_inner();
        self.depth -= 1;
        r
    }
    fn expr_inner(&mut self) -> Result<Node, Err> {
        if self.is_kw("await") || self.is_kw("yield") { return Err("`await` and `yield` do not exist here: a value is computed in one evaluation, and a write that starts an effect has its receipt in a later round (read <entity>.<verb>_result)".into()); }
        if self.is_kw("lambda") { return Err("not allowed in an expression: Lambda (there are no functions: write a comprehension [f(x) for x in xs], or sort_by(rows, key))".into()); }
        let e = self.or_test()?;
        if !self.is_kw("if") { return Ok(e); }
        self.next();
        let cond = self.or_test()?;
        if !self.is_kw("else") { return Err("not an expression: `if` needs its `else`".into()); }
        self.next();
        let other = self.expr()?;
        Ok(Node::If(Box::new(e), Box::new(cond), Box::new(other)))
    }
    fn or_test(&mut self) -> Result<Node, Err> {
        let a = self.and_test()?;
        if !self.is_kw("or") { return Ok(a); }
        let mut v = vec![a];
        while self.is_kw("or") { self.next(); v.push(self.and_test()?); }
        Ok(Node::Or(v))
    }
    fn and_test(&mut self) -> Result<Node, Err> {
        let a = self.not_test()?;
        if !self.is_kw("and") { return Ok(a); }
        let mut v = vec![a];
        while self.is_kw("and") { self.next(); v.push(self.not_test()?); }
        Ok(Node::And(v))
    }
    fn not_test(&mut self) -> Result<Node, Err> {
        if self.is_kw("not") { self.next(); self.nest()?; let o = self.not_test(); self.depth -= 1; return Ok(Node::Not(Box::new(o?))); }
        self.comparison()
    }
    fn comp_op(&mut self) -> Result<Option<Cmp>, Err> {
        let c = match self.peek() {
            Tok::P("==") => Cmp::Eq, Tok::P("!=") => Cmp::Ne, Tok::P("<") => Cmp::Lt, Tok::P("<=") => Cmp::Le,
            Tok::P(">") => Cmp::Gt, Tok::P(">=") => Cmp::Ge,
            Tok::Name(x) if x == "in" => Cmp::In,
            Tok::Name(x) if x == "not" => {
                if matches!(self.t.get(self.i + 1), Some(Tok::Name(y)) if y == "in") { self.next(); Cmp::NotIn } else { return Ok(None); }
            }
            Tok::Name(x) if x == "is" => return Err(IS_CHAIN.into()),
            _ => return Ok(None),
        };
        self.next();
        Ok(Some(c))
    }
    fn comparison(&mut self) -> Result<Node, Err> {
        let a = self.arith()?;
        if self.in_match {
            if self.is_ci("contains") { self.next(); let b = self.arith()?; return Ok(Node::Compare(Box::new(b), vec![(Cmp::In, a)])); }
            if self.is_ci("starts") || self.is_ci("ends") {
                let f = if self.is_ci("starts") { "startswith" } else { "endswith" };
                self.next();
                if !self.is_ci("with") { return Err(format!("match: `{}` is followed by `with`", if f == "startswith" { "starts" } else { "ends" })); }
                self.next();
                let b = self.arith()?;
                return Ok(Node::Call(f.into(), vec![a, b]));
            }
            if self.is_p("=") && matches!(self.t.get(self.i + 1), Some(Tok::P("~"))) { return Err("match: `=~` (a regex test) is not built: use `contains`, `starts with` or `ends with`".into()); }
        }
        if self.is_kw("is") { return self.is_clause(a); }
        let mut ops = Vec::new();
        while let Some(c) = self.comp_op()? { let b = self.arith()?; ops.push((c, b)); }
        if ops.is_empty() { return Ok(a); }
        Ok(Node::Compare(Box::new(a), ops))
    }
    /// `is Kind`, `is not Kind`, `is (A, B)`: the right side is names, never evaluated. It does not chain with another comparison.
    fn is_clause(&mut self, a: Node) -> Result<Node, Err> {
        self.next();
        let neg = if self.is_kw("not") { self.next(); true } else { false };
        let mut names: Vec<String> = vec![];
        let mut name = |p: &mut P| -> Result<(), Err> {
            match p.next() {
                Tok::Name(n) if n == "None" => Err("`is None` is not a test: write `x == None` for the null test".into()),
                Tok::Name(n) if !KEYWORDS.contains(&n.as_str()) && n != "True" && n != "False" => { names.push(n); Ok(()) }
                _ => Err(IS_NAMES.into()),
            }
        };
        if self.is_p("(") {
            self.next();
            loop {
                name(self)?;
                if self.is_p(",") { self.next(); if self.is_p(")") { break; } continue; }
                break;
            }
            if !self.is_p(")") { return Err(IS_NAMES.into()); }
            self.next();
        } else { name(self)?; }
        if self.is_p(".") || self.is_p("(") || self.is_p("[") { return Err(IS_NAMES.into()); }
        let mut seen: Vec<&String> = vec![];
        for n in &names { if !seen.contains(&n) { seen.push(n); } }
        let clash = seen.iter().enumerate().any(|(i, a)| seen[i + 1..].iter().any(|b| (VALUE_KINDS.contains(&a.as_str()) || VALUE_KINDS.contains(&b.as_str())) && !kinds_compatible(a, b)));
        if clash {
            return Err(format!("`is ({})`: those kinds can never both match (a value is of one kind; only classes can be listed together)", names.join(", ")));
        }
        if matches!(self.peek(), Tok::P("==" | "!=" | "<" | "<=" | ">" | ">=")) || self.is_kw("in") || self.is_kw("is") || (self.is_kw("not") && matches!(self.t.get(self.i + 1), Some(Tok::Name(y)) if y == "in")) {
            return Err(IS_CHAIN.into());
        }
        Ok(Node::Is(Box::new(a), names, neg))
    }
    fn arith(&mut self) -> Result<Node, Err> {
        let mut a = self.term()?;
        loop {
            let op = if self.is_p("+") { Op::Add } else if self.is_p("-") { Op::Sub } else { break };
            self.next();
            let b = self.term()?;
            a = Node::Bin(op, Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    fn term(&mut self) -> Result<Node, Err> {
        let mut a = self.factor()?;
        loop {
            let op = if self.is_p("*") { Op::Mul } else if self.is_p("/") { Op::Div }
                     else if self.is_p("//") { return Err("`//` is not an operator here: arithmetic is + - * /; Int(a / b) drops the fraction".into()); }
                     else if self.is_p("%") { return Err("`%` is not an operator here: arithmetic is + - * /; the remainder of a by b is a - Int(a / b) * b".into()); }
                     else if self.is_p("@") { return Err("`@` is not an operator here: arithmetic is + - * /; the dot product of two vectors is dot(a, b)".into()); }
                     else { break };
            self.next();
            let b = self.factor()?;
            a = Node::Bin(op, Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    fn factor(&mut self) -> Result<Node, Err> {
        if self.is_p("-") { self.next(); self.nest()?; let o = self.factor(); self.depth -= 1; return Ok(Node::Neg(Box::new(o?))); }
        if self.is_p("+") { return Err("a unary `+` is not an operator here: write the value itself (`5`, not `+5`)".into()); }
        if self.is_p("~") { return Err("`~` is not an operator here: use `not` for a flag; arithmetic is + - * /".into()); }
        let a = self.primary()?;
        if self.is_p("**") { return Err("`**` is not an operator here: arithmetic is + - * /; a power is a repeated product (a * a)".into()); }
        Ok(a)
    }
    fn primary(&mut self) -> Result<Node, Err> {
        let mut a = self.atom()?;
        loop {
            if self.is_p(".") {
                self.next();
                match self.next() {
                    Tok::Name(n) => { a = Node::Attr(Box::new(a), n); }
                    _ => return Err("not an expression: attribute".into()),
                }
            } else if self.is_p("(") {
                let f = match a { Node::Name(ref n) => n.clone(), Node::Const(V::None) => "None".to_string(), Node::Attr(..) => return Err("there are no methods: call a built-in as a function, `lower(x)` and not `x.lower()`; the built-ins are listed in docs/cliffvm.md".into()), _ => return Err("only the built-ins may be called: a call is `name(args)` with the name of a built-in".into()) };
                self.next();
                self.skip_nl();
                let mut args = Vec::new();
                let mut named: Vec<(String, Node)> = Vec::new();
                while !self.is_p(")") {
                    if self.is_p("*") || self.is_p("**") { return Err("not allowed in an expression: Starred".into()); }
                    if matches!(self.peek(), Tok::Name(_)) && matches!(self.t.get(self.i + 1), Some(Tok::P("="))) {
                        return Err(format!("arguments are positional: write `{}(value)`, not `{}(name=value)` (`name: value` is for a constructor)", f, f));
                    }
                    // `name: value`: a constructor's argument
                    if let (Tok::Name(n), Some(Tok::P(":"))) = (self.peek().clone(), self.t.get(self.i + 1)) {
                        if KEYWORDS.contains(&n.as_str()) || ["True", "False", "None"].contains(&n.as_str()) { return Err(format!("not an argument name: {:?}", n)); }
                        self.next(); self.next();
                        if named.iter().any(|(k, _)| *k == n) { return Err(format!("the constructor argument `{}` is given twice", n)); }
                        named.push((n, self.expr()?));
                    } else {
                        args.push(self.expr()?);
                    }
                    self.skip_nl();
                    if !self.is_p(")") { self.expect(",")?; }
                    self.skip_nl();
                }
                self.next();
                if named.is_empty() { a = Node::Call(f, args); }
                else if !args.is_empty() { return Err(format!("a constructor's arguments are all named (name: value): {}(...)", f)); }
                else { a = Node::Ctor(f, named); }
            } else if self.is_p("[") {
                self.next();
                let idx = self.expr()?;
                if self.is_p(":") { return Err("slices are not allowed in an expression: use head / pluck".into()); }
                self.expect("]")?;
                a = Node::Index(Box::new(a), Box::new(idx));
            } else {
                break;
            }
        }
        Ok(a)
    }
    fn is_ci(&self, k: &str) -> bool { matches!(self.peek(), Tok::Name(x) if x.eq_ignore_ascii_case(k)) }
    /// `(var:Class)`, `(var)`, `(:Class)` or `()`: the name (made up when there is none) and the label.
    fn m_node(&mut self, n: usize) -> Result<(String, Option<String>), Err> {
        self.expect("(")?;
        let anon = format!("_m{n}");
        let r = match self.next() {
            Tok::Ent(t) => match t.split_once(':') { Some((v, l)) if !l.contains(':') && !l.is_empty() => (v.to_string(), Some(l.to_string())), _ => return Err(format!("match: a node is (name:Class), not ({t})")) },
            Tok::Name(v) => (v, None),
            Tok::P(":") => match self.next() { Tok::Name(l) => (anon, Some(l)), _ => return Err("match: a label is a class name, (:Class)".into()) },
            Tok::P(")") => { self.i -= 1; (anon, None) }
            _ => return Err("match: a node is (name:Class)".into()),
        };
        self.expect(")")?;
        Ok(r)
    }
    fn m_edge(&mut self) -> Result<Option<(bool, String)>, Err> {
        let back = if self.is_p("<") { self.next(); true } else { false };
        if !self.is_p("-") { if back { return Err("match: an edge is <-[:property]- or -[:property]->".into()); } return Ok(None); }
        self.next();
        if !self.is_p("[") { return Err("match: an edge is -[:property]-> or <-[:property]-".into()); }
        self.next();
        if !self.is_p(":") { return Err("match: an edge names its property after a colon, -[:property]->".into()); }
        self.next();
        let prop = match self.next() { Tok::Name(p) => p, _ => return Err("match: an edge names its property, -[:property]->".into()) };
        self.expect("]")?;
        if !self.is_p("-") { return Err("match: an edge ends with - or ->".into()); }
        self.next();
        if back { return Ok(Some((true, prop))); }
        if !self.is_p(">") { return Err("match: an edge has a direction, -[:property]-> or <-[:property]-".into()); }
        self.next();
        Ok(Some((false, prop)))
    }
    fn parse_match(&mut self) -> Result<Node, Err> {
        let was = self.in_match;
        self.in_match = true;
        let r = self.parse_match_clauses();
        self.in_match = was;
        r
    }
    fn tok_text(&self) -> String { match self.peek() { Tok::Name(n) => format!("`{n}`"), Tok::P(p) => format!("`{p}`"), Tok::Int(n) => n.to_string(), Tok::Float(f) => f.to_string(), Tok::Str(t) => format!("{t:?}"), Tok::Ent(t) | Tok::Seg(t) => format!("`{t}`"), Tok::End => "the end of the expression".into() } }
    /// `count(x)`, `count(distinct x)`, `count(*)`, `sum(e)`, `avg(e)`, `min(e)`, `max(e)`, `collect(e)`: its kind, distinct, its argument and the text a column of it is named by.
    fn m_agg(&mut self) -> Result<Option<(AggKind, bool, Option<Node>, String)>, Err> {
        let kind = match self.peek() { Tok::Name(n) if matches!(self.t.get(self.i + 1), Some(Tok::P("("))) => match n.to_ascii_lowercase().as_str() { "count" => AggKind::Count, "sum" => AggKind::Sum, "avg" => AggKind::Avg, "min" => AggKind::Min, "max" => AggKind::Max, "collect" => AggKind::Collect, _ => return Ok(None) }, _ => return Ok(None) };
        let name = match self.next() { Tok::Name(n) => n.to_ascii_lowercase(), _ => unreachable!() };
        self.next();
        let distinct = if self.is_ci("distinct") { self.next(); true } else { false };
        let (arg, text) = if self.is_p("*") {
            if kind != AggKind::Count { return Err(format!("match: `{name}(*)`: only count takes *")); }
            self.next(); (None, "*".to_string())
        } else {
            let e = self.expr()?;
            let t = match &e { Node::Name(n) => n.clone(), Node::Attr(b, a) => match &**b { Node::Name(n) => format!("{n}.{a}"), _ => String::new() }, _ => String::new() };
            (Some(e), t)
        };
        self.expect(")")?;
        let key = if text.is_empty() { String::new() } else { format!("{name}({}{text})", if distinct { "distinct " } else { "" }) };
        Ok(Some((kind, distinct, arg, key)))
    }
    fn parse_match_clauses(&mut self) -> Result<Node, Err> {
        let mut steps: Vec<MStep> = vec![];
        let (v, l) = self.m_node(0)?;
        if l.is_none() { return Err("match: the first node needs a class, (name:Class): it is what the rows are listed from".into()); }
        steps.push(MStep { var: v, label: l, via: MVia::Class });
        while let Some((back, prop)) = self.m_edge()? {
            let (v, l) = self.m_node(steps.len())?;
            if steps.iter().any(|s| s.var == v) { return Err(format!("match: {v} is named twice in the pattern: a name is bound once")); }
            let from = steps.len() - 1;
            steps.push(MStep { var: v, label: l, via: if back { MVia::Back(from, prop) } else { MVia::Fwd(from, prop) } });
        }
        let cond = if self.is_ci("where") { self.next(); Some(self.expr()?) } else { None };
        if !self.is_ci("return") { return Err(format!("match: the pattern is followed by `where ...` or `return ...`, not {}", self.tok_text())); }
        self.next();
        let distinct = if self.is_ci("distinct") { self.next(); true } else { false };
        let mut items: Vec<(String, MItem)> = vec![];
        loop {
            if matches!(self.peek(), Tok::End | Tok::P(")") | Tok::P("]") | Tok::P(";")) { return Err("match: `return` needs an item to return".into()); }
            let (item, auto) = match self.m_agg()? {
                Some((k, d, arg, key)) => (MItem::Agg(k, d, arg), key),
                None => { let e = self.expr()?; let key = match &e { Node::Name(n) => n.clone(), Node::Attr(b, a) => match &**b { Node::Name(n) => format!("{n}.{a}"), _ => String::new() }, _ => String::new() }; (MItem::Plain(e), key) }
            };
            let key = if self.is_ci("as") { self.next(); match self.next() { Tok::Name(a) => a, _ => return Err("match: `as` names the column".into()) } } else if auto.is_empty() { return Err("match: write `<expression> as <name>`: only a name, `name.property` or `count(name)` is a column without one".into()) } else { auto };
            items.push((key, item));
            if self.is_p(",") { self.next(); } else { break; }
        }
        let aggregated = items.iter().any(|(_, i)| matches!(i, MItem::Agg(..)));
        let mut order: Vec<(MOrd, bool)> = vec![];
        if self.is_ci("order") {
            self.next();
            if !self.is_ci("by") { return Err("match: order by <expression> [desc]".into()); }
            self.next();
            loop {
                let (o, text) = match self.m_agg()? {
                    Some((_, _, _, key)) => match items.iter().position(|(k, _)| *k == key) { Some(ix) if !key.is_empty() => (MOrd::Col(ix), key), _ => return Err("match: order by an aggregate names one the return lists, `return count(a) ... order by count(a)`".into()) },
                    None => { let e = self.expr()?; let text = match &e { Node::Name(n) => n.clone(), Node::Attr(b, a) => match &**b { Node::Name(n) => format!("{n}.{a}"), _ => String::new() }, _ => String::new() };
                        match items.iter().position(|(k, _)| !text.is_empty() && *k == text) { Some(ix) if !steps.iter().any(|s| s.var == text) => (MOrd::Col(ix), text), _ => (MOrd::Expr(e), text) } }
                };
                if aggregated && matches!(o, MOrd::Expr(_)) { return Err(format!("match: with count, sum, avg, min, max or collect, order by names a returned column ({})", if text.is_empty() { "an expression is not one".to_string() } else { format!("`{text}` is not returned") })); }
                let desc = if self.is_ci("desc") { self.next(); true } else { if self.is_ci("asc") { self.next(); } false };
                order.push((o, desc));
                if self.is_p(",") { self.next(); } else { break; }
            }
        }
        let mut skip = 0usize; let mut limit = None;
        loop {
            if self.is_ci("skip") { self.next(); match self.next() { Tok::Int(n) if n >= 0 => skip = n as usize, _ => return Err("match: skip takes a whole number".into()) } }
            else if self.is_ci("limit") { self.next(); match self.next() { Tok::Int(n) if n >= 0 => limit = Some(n as usize), _ => return Err("match: limit takes a whole number".into()) } }
            else { break; }
        }
        Ok(Node::Match(Box::new(MatchSpec { steps, cond, items, distinct, order, skip, limit })))
    }
    fn atom(&mut self) -> Result<Node, Err> {
        match self.next() {
            Tok::Int(v) => { Ok(Node::Const(V::Int(v))) }
            Tok::Float(v) => { Ok(Node::Const(V::Float(v))) }
            Tok::Str(s) => {
                let mut s = s;
                while let Tok::Str(more) = self.peek().clone() { self.next(); s.push_str(&more); }
                Ok(Node::Const(V::Str(s)))
            }
            Tok::P("${") => {
                let e = self.expr()?;
                self.expect("}")?;
                Ok(Node::Dyn(Box::new(e)))
            }
            Tok::Ent(text) => {
                let mut parts = vec![EntPart::Lit(text)];
                loop {
                    if self.is_p("[") {
                        self.next();
                        let k = self.expr()?;
                        self.expect("]")?;
                        parts.push(EntPart::Key(k));
                    } else if matches!(self.peek(), Tok::Seg(_)) && matches!(parts.last(), Some(EntPart::Key(_))) {
                        if let Tok::Seg(t) = self.next() { parts.push(EntPart::Lit(t)); }
                    } else { break; }
                }
                Ok(Node::Ent(parts))
            }
            Tok::Name(n) => {
                match n.as_str() {
                    "True" => { Ok(Node::Const(V::Bool(true))) }
                    "False" => { Ok(Node::Const(V::Bool(false))) }
                    "None" => { Ok(Node::Const(V::None)) }
                    k if k.eq_ignore_ascii_case("match") && self.is_p("(") => self.parse_match(),
                    k if self.in_match && k.eq_ignore_ascii_case("true") => Ok(Node::Const(V::Bool(true))),
                    k if self.in_match && k.eq_ignore_ascii_case("false") => Ok(Node::Const(V::Bool(false))),
                    k if self.in_match && k.eq_ignore_ascii_case("null") => Ok(Node::Const(V::None)),
                    k if k.eq_ignore_ascii_case("optional") && self.is_ci("match") => Err("match: `optional match` is not built: a match lists the rows where the whole pattern holds".into()),
                    k if KEYWORDS.contains(&k) => Err(format!("not an expression: {:?}", k)),
                    _ => { Ok(Node::Name(n)) }
                }
            }
            Tok::P("(") => {
                if self.block {
                    while self.is_p(";") { self.next(); }
                    if self.at_local() { let b = self.block_body()?; self.expect(")")?; return Ok(b); }
                }
                if self.is_p(")") { self.next(); return Ok(Node::List(vec![])); }
                let first = self.expr()?;
                if self.is_p(")") { self.next(); return Ok(first); }
                self.skip_nl();
                let mut v = vec![first];
                while self.is_p(",") {
                    self.next();
                    self.skip_nl();
                    if self.is_p(")") { break; }
                    v.push(self.expr()?);
                    self.skip_nl();
                }
                self.expect(")")?;
                Ok(Node::List(v))
            }
            Tok::P("[") => {
                let mut v = Vec::new();
                self.skip_nl();
                while !self.is_p("]") {
                    v.push(self.expr()?);
                    self.skip_nl();
                    if self.is_kw("for") {
                        if v.len() != 1 { return Err("a comprehension starts the list: [x for x in xs]".into()); }
                        self.next();
                        let var = match self.next() { Tok::Name(n) if !KEYWORDS.contains(&n.as_str()) => n, _ => return Err("for needs a name".into()) };
                        if !self.is_kw("in") { return Err("expected `in` in a comprehension".into()); }
                        self.next();
                        let iter = self.or_test()?;
                        self.skip_nl();
                        let cond = if self.is_kw("if") { self.next(); Some(Box::new(self.or_test()?)) } else { None };
                        self.skip_nl();
                        self.expect("]")?;
                        let elt = v.pop().unwrap();
                        return Ok(Node::Comp(Box::new(elt), var, Box::new(iter), cond));
                    }
                    if !self.is_p("]") { self.expect(",")?; }
                    self.skip_nl();
                }
                self.next();
                Ok(Node::List(v))
            }
            Tok::P("{") => {
                let mut v = Vec::new();
                self.skip_nl();
                while !self.is_p("}") {
                    let k = self.expr()?;
                    self.skip_nl();
                    if !self.is_p(":") { return Err("not allowed in an expression: Set (use a list [a, b]; distinct(list) drops the repeats)".into()); }
                    self.next();
                    self.skip_nl();
                    let val = self.expr()?;
                    self.skip_nl();
                    let key = match &k { Node::Const(V::Str(s)) => s.clone(), _ => return Err("a dict's keys are literal strings: write {'a': v}; a computed key is read as d[k]".into()) };
                    v.push((key, val));
                    if !self.is_p("}") { self.expect(",")?; }
                    self.skip_nl();
                }
                self.next();
                Ok(Node::Dict(v))
            }
            t => Err(format!("not an expression: unexpected {:?}", t)),
        }
    }
}

/// What follows a complete expression and should not.
fn trailing(t: &Tok) -> String {
    match t {
        Tok::P(")") | Tok::P("]") | Tok::P("}") => "not an expression: a closing bracket with no opener".into(),
        Tok::P("&") | Tok::P("|") => "not an expression: write and / or, not & or |".into(),
        Tok::Name(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Ent(_) => "not an expression: two values in a row; put an operator (+ - * /) or a comma between them".into(),
        _ => "not an expression: trailing input after a complete expression".into(),
    }
}

/// The constructor `src` is exactly: `Class(name: value, ...)` (a `Node::Ctor`) or `make(cls, props)` (a `Node::Call` named `make`: the class a text and the props a dict, both values read at run time); the reason when it is neither.
pub fn parse_ctor(src: &str) -> Result<Node, String> {
    let toks = lex(src, false)?;
    let mut p = P { t: toks, i: 0, depth: 0, block: false, in_match: false };
    let n = p.expr()?;
    if *p.peek() != Tok::End { return Err(trailing(p.peek())); }
    match &n {
        Node::Ctor(..) => Ok(n),
        Node::Call(f, a) if f == MAKE => if a.len() == 2 { Ok(n) } else { Err(format!("`{MAKE}` takes the class and the props: `{MAKE}(cls, props)` (a text and a dict), got {} argument(s)", a.len())) },
        Node::Call(f, _) => Err(format!("`{}(...)` takes named arguments to make an entity: `{}(name: value, ...)`", f, f)),
        _ => Err("an entity on the left of `=` takes a constructor: `Class(name: value, ...)` or `make(cls, props)`".into()),
    }
}

/// The constructor from values: `<entity> = make(cls, props)`, the same constructor as `Class(name: value, ...)` with the class and the properties given as values.
pub const MAKE: &str = "make";

/// A plain expression (a setter's value or condition, a vector read): no blocks.
pub fn parse(src: &str) -> Result<Node, Err> { parse_with(src, false) }

/// A getter's body: `name = expr` lines (locals), then the value; lines are separated by `\n`.
pub fn parse_block(src: &str) -> Result<Node, Err> { parse_with(src, true) }

fn parse_with(src: &str, block: bool) -> Result<Node, Err> {
    let toks = lex(src, block)?;
    let mut p = P { t: toks, i: 0, depth: 0, block, in_match: false };
    let e = if block { p.block_body()? } else { p.expr()? };
    if *p.peek() != Tok::End { return Err(trailing(p.peek())); }
    Ok(e)
}

impl P {
    /// A newline between the elements of a list, the entries of a dict or the arguments of a call is a space (in a block a newline is a `;`, which only a parenthesised block and a line's end mean).
    fn skip_nl(&mut self) { while self.block && self.is_p(";") { self.next(); } }
    /// at `name =` (an assignment, not `==`): the start of a local line
    fn at_local(&self) -> bool {
        matches!(self.peek(), Tok::Name(_)) && matches!(self.t.get(self.i + 1), Some(Tok::P("=")))
    }
    /// locals, then the value: `(name = expr ;)* expr`
    fn block_body(&mut self) -> Result<Node, Err> {
        let mut lets: Vec<(String, Node)> = vec![];
        loop {
            while self.is_p(";") { self.next(); }
            if !self.at_local() { break; }
            let name = match self.next() { Tok::Name(n) => n, _ => unreachable!() };
            if KEYWORDS.contains(&name.as_str()) || ["True", "False", "None"].contains(&name.as_str()) { return Err(format!("not a name for a local: {:?}", name)); }
            self.next();
            let e = self.expr()?;
            if !self.is_p(";") { return Err(format!("not an expression: the local `{}` is one line, then a new line", name)); }
            lets.push((name, e));
        }
        if matches!(self.peek(), Tok::End) || self.is_p(")") {
            return Err(if lets.is_empty() { "not an expression: empty".into() } else { "a block ends with its value: its last line is not a local".into() });
        }
        let mut node = self.expr()?;
        while self.is_p(";") { self.next(); }
        while let Some((name, v)) = lets.pop() { node = Node::Let(name, Box::new(v), Box::new(node)); }
        Ok(node)
    }
}

pub struct Cache { m: HashMap<String, Rc<Result<Node, Err>>> }

impl Cache {
    pub fn new() -> Self { Cache { m: HashMap::new() } }
    #[cfg(feature = "alloc-stats")]
    pub fn len(&self) -> usize { self.m.len() }
    /// Parsed as a block (a getter's body); an ordinary expression is a block of one line.
    pub fn get(&mut self, src: &str) -> Rc<Result<Node, Err>> {
        if let Some(h) = self.m.get(src) { return h.clone(); }
        if self.m.len() > 4096 { self.m.clear(); }
        let r = Rc::new(parse_block(src));
        self.m.insert(src.to_string(), r.clone());
        r
    }
}

// ---- evaluation ----------------------------------------------------------------------------------

/// What an expression reads off an entity.
pub trait World {
    fn attr(&self, eid: &str, attr: &str) -> V;
    /// `time(<entity>.<prop>)`: when the property's value last changed (the property is passed, not its value). A world with no such time answers null.
    fn changed_at(&self, _eid: &str, _prop: &str) -> V { V::None }
    /// The entities whose `prop` holds `eid` (a list containing it, or equal to it): `referencing(x, 'prop')`.
    fn refs(&self, _eid: &str, _prop: &str) -> Vec<String> { vec![] }
    /// A function the host runs (the seat's `recall(...)` and the other banner built-ins). None: not the host's.
    fn host(&self, _f: &str, _a: &[V]) -> Option<Result<V, Err>> { None }
    /// Is the entity of this class: its `parents` (nearest first), an ancestor's, or the root `Entity`? (`x is Trip`)
    fn is_class(&self, _eid: &str, _cls: &str) -> bool { false }
    /// `meta(eid)`: the metadata of an entity as a dict of names (class, parents, properties, getters, setters), no values. A null when it is not there or not loaded yet.
    fn meta(&self, _eid: &str) -> V { V::None }
    /// E2 (the read path): the graph's SHAPE -- a class's getters/setters and the pack that OWNS each definition, so a model that may only author packs can see what is already defined and who owns it. `""` = every class.
    fn structure(&self, _cls: &str) -> V { V::None }
    /// `eval(entity, text)`: evaluate a block of text with `this` = the entity, in the reader's own evaluation (what it reads is read by the reader). An Error value when it cannot be.
    fn eval_text(&self, _eid: &str, _src: &str) -> V { V::err("eval is not available in this evaluation") }
    /// `changes(since)`: the AUTHORED changes since the round `since` (#1143), `{head, rows: [{seq, eid, prop, new, by}]}`. Authored = outside + setter-origin; a getter recompute and a VIRTUAL entity are not changes.
    /// `reads(eid)`: per getter, the cells it read last (`{getter: [{eid, prop}]}`); the picture of the graph's edges
    fn reads(&self, _eid: &str) -> V { V::None }
    fn changes(&self, _since: i64) -> V { V::None }
}

pub fn nullish(v: &V) -> bool { matches!(v, V::None | V::Nil(_)) }

/// The separator of one path's steps (a list index, a dict key) in the key a nested reasoned null is remembered under.
pub const PATH_SEP: char = '\u{1}';

/// The reasoned nulls INSIDE a list or a dict, each as (path, reason): the path is the list indexes and dict keys down to it, joined by `PATH_SEP`.
/// A stored value is JSON, where every null is plain; the engine remembers these beside it (`Core.why`) so that a read of the stored value gives them back.
pub fn nested_nulls(v: &V) -> Vec<(String, Reason)> {
    fn walk(v: &V, path: &mut Vec<String>, out: &mut Vec<(String, Reason)>) {
        match v {
            V::List(l) => for (i, x) in l.iter().enumerate() { path.push(i.to_string()); walk(x, path, out); path.pop(); },
            V::Dict(d) => for (k, x) in d { path.push(k.clone()); walk(x, path, out); path.pop(); },
            V::Nil(r) if !path.is_empty() => out.push((path.join(&PATH_SEP.to_string()), r.clone())),
            _ => {}
        }
    }
    let mut out = vec![];
    walk(v, &mut vec![], &mut out);
    out
}

/// `nested_nulls` read back: the null at each path becomes the reasoned null again (a path that no longer fits the value is skipped).
pub fn overlay_nulls(v: &mut V, nulls: &[(String, Reason)]) {
    fn put(v: &mut V, path: &[&str], reason: &Reason) {
        match path.split_first() {
            None => if matches!(v, V::None) { *v = V::Nil(reason.clone()); },
            Some((step, rest)) => match v {
                V::List(l) => if let Some(x) = step.parse::<usize>().ok().and_then(|i| l.get_mut(i)) { put(x, rest, reason); },
                V::Dict(d) => if let Some((_, x)) = d.iter_mut().find(|(k, _)| k == step) { put(x, rest, reason); },
                _ => {}
            },
        }
    }
    for (path, reason) in nulls { put(v, &path.split(PATH_SEP).collect::<Vec<_>>(), reason); }
}

fn shown_marker(key: &str, reason: &Reason) -> serde_json::Value { serde_json::Value::Object(std::iter::once((key.to_string(), serde_json::Value::String(reason.text()))).collect()) }
/// A value as JSON text for a person or a model to read (`str` of a list or a dict, the clifflet's printout): like `to_json`, except that a reasoned null
/// INSIDE a container is written `{"$null": "<reason>"}` so the reason is on the page. (`to_json`, what is stored and sent, keeps every null plain.)
pub fn to_json_shown(v: &V) -> Result<serde_json::Value, Err> {
    use serde_json::Value as J;
    Ok(match v {
        V::List(l) => J::Array(l.iter().map(|x| match x { V::Nil(r) => Ok(shown_marker("$null", r)), V::Error(r) => Ok(shown_marker("$error", r)), x => to_json_shown(x) }).collect::<Result<_, Err>>()?),
        V::Dict(d) => J::Object(d.iter().map(|(k, x)| Ok((k.clone(), match x { V::Nil(r) => shown_marker("$null", r), V::Error(r) => shown_marker("$error", r), x => to_json_shown(x)? }))).collect::<Result<_, Err>>()?),
        v => to_json(v)?,
    })
}

/// The Error among operands, if any: it wins over a plain null, the first one wins among several. (An Error is contagious wherever a value is USED.)
fn first_error(vals: &[&V]) -> Option<V> { vals.iter().find(|v| matches!(v, V::Error(_))).map(|v| (*v).clone()) }

/// The null an operation on null operands gives: the first reason carried, else `absent`.
fn null_of(vals: &[&V], what: &str) -> Option<V> {
    for v in vals { if let V::Nil(r) = v { return Some(V::Nil(r.clone())); } }
    if vals.iter().any(|v| matches!(v, V::None)) { return Some(V::absent(format!("operand of {what}"))); }
    None
}

pub fn truthy(v: &V) -> bool {
    match v {
        V::None | V::Nil(_) | V::Error(_) => false,
        V::Bool(b) => *b,
        V::Int(i) => *i != 0,
        V::Float(f) => *f != 0.0,
        V::Str(s) => !s.is_empty(),
        V::List(l) => !l.is_empty(),
        V::Dict(d) => !d.is_empty(),
        V::Ent(_) | V::Ref(..) => true,
    }
}

fn numf(v: &V) -> Option<f64> {
    match v { V::Bool(b) => Some(if *b { 1.0 } else { 0.0 }), V::Int(i) => Some(*i as f64), V::Float(f) => Some(*f), _ => None }
}

pub fn py_eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Int(x), V::Int(y)) => x == y,
        (V::Bool(x), V::Bool(y)) => x == y,
        (V::None | V::Nil(_), V::None | V::Nil(_)) => true,
        (V::Str(x), V::Str(y)) => x == y,
        (V::Ent(e), V::Str(t)) | (V::Str(t), V::Ent(e)) if reason_class(e).is_some() => reason_text(e).as_deref() == Some(t.as_str()),   // `why(x) == 'refused: boom'` still holds
        (V::List(x), V::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (V::Dict(x), V::Dict(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| k == k2 && py_eq(v, v2))),
        (V::Ent(x), V::Ent(y)) => x == y,
        _ => match (numf(a), numf(b)) { (Some(x), Some(y)) => x == y, _ => false },
    }
}

/// Python's ordering: Some(ordering) or None where Python raises TypeError.
fn py_cmp(a: &V, b: &V) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (V::Int(x), V::Int(y)) => Some(x.cmp(y)),
        (V::Str(x), V::Str(y)) => Some(x.cmp(y)),
        (V::List(x), V::List(y)) => {
            for (p, q) in x.iter().zip(y) {
                if !py_eq(p, q) { return py_cmp(p, q); }
            }
            Some(x.len().cmp(&y.len()))
        }
        _ => match (numf(a), numf(b)) { (Some(x), Some(y)) => x.partial_cmp(&y), _ => None },
    }
}

/// Strict total order over all `V` values for sorting (`sort_by`, `match ... order by`):
/// nulls (`None`/`Nil`) come first ascending (last descending), numbers compare by exact mathematical value
/// (with `-0.0 == 0.0` and `NaN`s equal to each other after `+inf`), and mixed types separate by kind rank
/// so `slice::sort_by` never sees a non-transitive comparator.
fn cmp_total(a: &V, b: &V) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn rank(v: &V) -> u8 {
        match v {
            V::None | V::Nil(_) => 0,
            V::Bool(_) | V::Int(_) | V::Float(_) => 1,
            V::Str(_) => 2,
            V::Ent(_) => 3,
            V::List(_) => 4,
            V::Dict(_) => 5,
            V::Error(_) => 6,
            V::Ref(..) => 7,
        }
    }
    fn cmp_int_float(i: i64, f: f64) -> Ordering {
        if f.is_nan() { return Ordering::Less; }
        if f.is_infinite() { return if f.is_sign_positive() { Ordering::Less } else { Ordering::Greater }; }
        if f >= 9223372036854775808.0 { return Ordering::Less; }
        if f < -9223372036854775808.0 { return Ordering::Greater; }
        let t = f.trunc() as i64;
        i.cmp(&t).then_with(|| {
            let fr = f.fract();
            if fr > 0.0 { Ordering::Less } else if fr < 0.0 { Ordering::Greater } else { Ordering::Equal }
        })
    }
    fn cmp_float(x: f64, y: f64) -> Ordering {
        match (x.is_nan(), y.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => if x == 0.0 && y == 0.0 { Ordering::Equal } else { x.total_cmp(&y) },
        }
    }
    let ra = rank(a);
    let rb = rank(b);
    if ra != rb { return ra.cmp(&rb); }
    match (a, b) {
        (V::None | V::Nil(_), V::None | V::Nil(_)) => Ordering::Equal,
        (V::Bool(x), V::Bool(y)) => x.cmp(y),
        (V::Bool(x), V::Int(y)) => i64::from(*x).cmp(y),
        (V::Int(x), V::Bool(y)) => x.cmp(&i64::from(*y)),
        (V::Bool(x), V::Float(y)) => cmp_int_float(i64::from(*x), *y),
        (V::Float(x), V::Bool(y)) => cmp_int_float(i64::from(*y), *x).reverse(),
        (V::Int(x), V::Int(y)) => x.cmp(y),
        (V::Int(x), V::Float(y)) => cmp_int_float(*x, *y),
        (V::Float(x), V::Int(y)) => cmp_int_float(*y, *x).reverse(),
        (V::Float(x), V::Float(y)) => cmp_float(*x, *y),
        (V::Str(x), V::Str(y)) => x.cmp(y),
        (V::Ent(x), V::Ent(y)) => x.cmp(y),
        (V::List(xs), V::List(ys)) => {
            for (p, q) in xs.iter().zip(ys) {
                let o = cmp_total(p, q);
                if o != Ordering::Equal { return o; }
            }
            xs.len().cmp(&ys.len())
        }
        (V::Dict(xs), V::Dict(ys)) => {
            let mut da: Vec<(&str, &V)> = xs.iter().map(|(k, v)| (k.as_str(), v)).collect();
            let mut db: Vec<(&str, &V)> = ys.iter().map(|(k, v)| (k.as_str(), v)).collect();
            da.sort_by(|p, q| p.0.cmp(q.0));
            db.sort_by(|p, q| p.0.cmp(q.0));
            for ((ka, va), (kb, vb)) in da.iter().zip(db.iter()) {
                let o = ka.cmp(kb).then_with(|| cmp_total(va, vb));
                if o != Ordering::Equal { return o; }
            }
            da.len().cmp(&db.len())
        }
        (V::Error(x), V::Error(y)) => x.text().cmp(&y.text()),
        _ => unreachable!(),
    }
}

fn contains(a: &V, b: &V) -> Option<bool> {
    match b {
        V::List(l) => Some(l.iter().any(|x| py_eq(a, x))),
        V::Str(s) => match a { V::Str(x) => Some(s.contains(x.as_str())), _ => None },
        V::Dict(d) => match a { V::Str(x) => Some(d.iter().any(|(k, _)| k == x)), V::Int(_) | V::Float(_) | V::Bool(_) | V::None | V::Nil(_) => Some(false), _ => None },
        _ => None,
    }
}

fn vec_of(v: &V) -> Result<Vec<f64>, Err> {
    match v {
        V::List(l) => {
            if l.len() > VEC_MAX { return Err("a vector is a flat list of numbers".into()); }
            l.iter().map(|x| match x {
                V::List(_) | V::Dict(_) => Err("a vector is a flat list of numbers".to_string()),
                _ => numf(x).ok_or_else(|| "could not convert to float".to_string()),
            }).collect()
        }
        V::Int(_) | V::Float(_) | V::Bool(_) => Err("a vector is a flat list of numbers".into()),
        _ => Err("could not convert to float".into()),
    }
}

fn num(v: &V) -> Result<&V, Err> {
    match v { V::Int(_) | V::Float(_) => Ok(v), _ => Err(format!("expected a number, got a {}", kind_word(v))) }
}

fn floats(v: Vec<f64>) -> V { V::List(v.into_iter().map(V::Float).collect()) }

fn vec_arith(op: Op, a: &V, b: &V) -> Result<V, Err> {
    let x: Vec<f64> = if let V::List(_) = a { vec_of(a)? } else { vec![numf(num(a)?).unwrap()] };
    let y: Vec<f64> = if let V::List(_) = b { vec_of(b)? } else { vec![numf(num(b)?).unwrap()] };
    let xs = matches!(a, V::List(_));
    let ys = matches!(b, V::List(_));
    let n = if x.len() == y.len() { x.len() } else if x.len() == 1 { y.len() } else if y.len() == 1 { x.len() } else {
        return Err(format!("vector arithmetic: the lists do not line up, have {} and {} numbers (one list and one number, or two lists of one length)", x.len(), y.len()));
    };
    let _ = (xs, ys);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let p = if x.len() == 1 { x[0] } else { x[i] };
        let q = if y.len() == 1 { y[0] } else { y[i] };
        let r = match op { Op::Add => p + q, Op::Sub => p - q, Op::Mul => p * q, Op::Div => p / q };
        if !r.is_finite() && p.is_finite() && q.is_finite() { return Err("vector arithmetic: floating point error".into()); }
        // numpy's errstate(all='raise') also raises on underflow: a non-zero result too small for a normal
        // float, or a product/quotient of non-zeros that rounds to zero (Memo's fuzz: `l / -1e308`)
        // (IEEE: tiny AND inexact; a sum of normals is exact, so only * and / of normal operands count)
        let normal = |x: f64| x.abs() >= f64::MIN_POSITIVE && x.is_finite();
        let muldiv = matches!(op, Op::Mul | Op::Div) && normal(p) && normal(q);
        let tiny = muldiv && r != 0.0 && r.abs() < f64::MIN_POSITIVE;
        let lost = muldiv && r == 0.0;
        if tiny || lost { return Err("vector arithmetic: underflow".into()); }
        out.push(r);
    }
    Ok(floats(out))
}

pub fn arith(op: Op, a: &V, b: &V) -> Result<V, Err> {
    let (ta, tb) = (reason_as_text(a), reason_as_text(b));   // an engine reason in arithmetic (`'x: ' + why(y)`) is its text
    let (a, b) = (ta.as_ref().unwrap_or(a), tb.as_ref().unwrap_or(b));
    if let Some(e) = first_error(&[a, b]) { return Ok(e); }
    if let Some(n) = null_of(&[a, b], "arithmetic") { return Ok(n); }
    if matches!(a, V::List(_)) || matches!(b, V::List(_)) { return vec_arith(op, a, b); }
    if let (V::Str(x), V::Str(y), Op::Add) = (a, b, op) { return Ok(V::Str(format!("{}{}", x, y))); }
    let (a, b) = (num(a)?, num(b)?);
    let r = match (a, b, op) {
        (V::Int(x), V::Int(y), Op::Add) => x.checked_add(*y).map(V::Int).ok_or("arithmetic: overflow")?,
        (V::Int(x), V::Int(y), Op::Sub) => x.checked_sub(*y).map(V::Int).ok_or("arithmetic: overflow")?,
        (V::Int(x), V::Int(y), Op::Mul) => x.checked_mul(*y).map(V::Int).ok_or("arithmetic: overflow")?,
        _ => {
            let (x, y) = (numf(a).unwrap(), numf(b).unwrap());
            if op == Op::Div && y == 0.0 { return Err("arithmetic: division by zero".into()); }
            V::Float(match op { Op::Add => x + y, Op::Sub => x - y, Op::Mul => x * y, Op::Div => x / y })
        }
    };
    if let V::Float(f) = r { if !f.is_finite() { return Err("not a finite number".into()); } }
    Ok(r)
}

fn norm(v: &[f64]) -> f64 { v.iter().map(|x| x * x).sum::<f64>().sqrt() }

pub fn dist(a: &[f64], b: &[f64]) -> f64 {
    let (na, nb) = (norm(a), norm(b));
    if a.len() != b.len() || na < 1e-12 || nb < 1e-12 { return 1.0; }
    1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() / (na * nb)
}

fn extreme(args: &[V], want: std::cmp::Ordering) -> Result<V, Err> {
    let items: Vec<V> = if args.len() == 1 {
        match &args[0] { V::List(l) => l.clone(), V::Str(s) => s.chars().map(|c| V::Str(c.to_string())).collect(), V::Dict(d) => d.iter().map(|(k, _)| V::Str(k.clone())).collect(), v => return Err(format!("min/max over one value takes a list, a text or a dict, got a {}", kind_word(v))) }
    } else { args.to_vec() };
    if items.is_empty() { return Err("min/max of an empty list: guard it with `if xs` (or `len(xs) > 0`)".into()); }
    let mut best = items[0].clone();
    for x in &items[1..] {
        match py_cmp(x, &best) { Some(o) if o == want => best = x.clone(), Some(_) => {}, None => return Err("'<' not supported".into()) }
    }
    Ok(best)
}

fn call(f: &str, a: Vec<V>, w: &dyn World) -> Result<V, Err> {
    // the builtins that read a text (or a list of them): an engine reason given to one is the text it always was (`len(why(x))`, `head(why(x), 20)`)
    let a: Vec<V> = if matches!(f, "len" | "head" | "tail" | "clip" | "json" | "plain" | "fit" | "num") { a.into_iter().map(|v| reason_as_text(&v).unwrap_or(v)).collect() } else { a };
    let argn = |n: usize| -> Result<(), Err> { if a.len() == n { Ok(()) } else { Err(format!("{}: takes {} arguments", f, n)) } };
    match f {
        // a cast: Int(x) is x when x is an int, else None('not-a-type: int expected, got text'); a null stays the null it was
        "Int" | "Float" | "Num" | "Text" | "Bool" | "List" | "Dict" => {
            argn(1)?;
            let v = &a[0];
            if nullish(v) { return Ok(v.clone()); }
            let ok = match (f, v) {
                ("Int", V::Int(_)) | ("Float", V::Float(_)) | ("Num", V::Int(_) | V::Float(_)) | ("Text", V::Str(_)) | ("Bool", V::Bool(_))
                | ("List", V::List(_)) | ("Dict", V::Dict(_)) => true,
                _ => false,
            };
            Ok(if ok { v.clone() } else { V::err(format!("not-a-type: {} expected, got {}", f.to_lowercase(), kind_of(v))) })
        }
        // Error('reason') makes a failure: the remedy is part of the text (docs/c1f-error.md)
        "Error" => { argn(1)?; Ok(V::Error(Reason::of(&a[0]))) }
        // None is a class like any other: None('why') constructs a null that carries its reason (None() says "null")
        "None" => Ok(V::Nil(match a.len() { 0 => "null".into(), 1 => Reason::of(&a[0]), _ => return Err("None(reason) takes at most one reason (a text)".into()) })),
        // why(x): the reason a null carries as text (`absent ...`, `error: ...`, `pending: ...`, the text of None('...')); None when x is not a reasoned null
        "why" => { argn(1)?; Ok(match &a[0] { V::Nil(r) | V::Error(r) => r.value(), _ => V::None }) }
        "dot" => { argn(2)?; let (x, y) = (vec_of(&a[0])?, vec_of(&a[1])?); if x.len() != y.len() { return Err(format!("dot: the vectors do not line up, have {} and {} numbers", x.len(), y.len())); } Ok(V::Float(x.iter().zip(&y).map(|(p, q)| p * q).sum())) }
        "norm" => { argn(1)?; Ok(V::Float(norm(&vec_of(&a[0])?))) }
        "distance" => { argn(2)?; Ok(V::Float(dist(&vec_of(&a[0])?, &vec_of(&a[1])?))) }
        // recall(ask): the whole recall pipeline for a text, read where it is needed (docs/recall-tool.md in membrane; src/recall.rs)
        "recall" => crate::recall::run(&a, w),
        "unit" => { argn(1)?; let x = vec_of(&a[0])?; let n = norm(&x); Ok(floats(if n > 1e-12 { x.iter().map(|v| v / n).collect() } else { x })) }
        // vsum(vectors, weights?) (#1143, operator 2026-11-15): the weighted sum of a list of vectors, in f32, in list order (weights default to 1)
        "vsum" => {
            if a.is_empty() || a.len() > 2 { return Err("vsum(vectors, weights?): 1 or 2 arguments".into()); }
            let V::List(vs) = &a[0] else { return Err("vsum(vectors, weights?): the first argument is a list of vectors".into()) };
            if vs.is_empty() { return Err("vsum: no vector to add (an empty list has no dimension)".into()); }
            let ws: Option<Vec<f32>> = match a.get(1) {
                None => None,
                Some(V::List(w)) => {
                    if w.len() != vs.len() { return Err(format!("vsum: {} vectors and {} weights (one weight per vector)", vs.len(), w.len())); }
                    Some(w.iter().map(|x| match x { V::Int(_) | V::Float(_) => Ok(numf(x).unwrap() as f32), _ => Err(format!("vsum: a weight is a number, got a {}", kind_of(x))) }).collect::<Result<_, Err>>()?)
                }
                Some(x) => return Err(format!("vsum: the weights are a list of numbers, got a {}", kind_of(x))),
            };
            let mut acc: Vec<f32> = vec![];
            for (i, v) in vs.iter().enumerate() {
                if !matches!(v, V::List(_)) { return Err(format!("vsum(vectors, weights?): the first argument is a list of vectors (item {} is a {})", i, kind_of(v))); }
                let x = vec_of(v).map_err(|e| format!("vsum: vector {}: {}", i, e))?;
                if i == 0 { acc = vec![0.0; x.len()]; }
                if x.len() != acc.len() { return Err(format!("vsum: vector {} has dimension {}, the first has {}", i, x.len(), acc.len())); }
                let w = ws.as_ref().map_or(1.0, |w| w[i]);
                for (s, p) in acc.iter_mut().zip(&x) { *s += w * (*p as f32); }
            }
            if acc.iter().any(|x| !x.is_finite()) { return Err("vsum: not a finite number (an f32 overflowed)".into()); }
            Ok(floats(acc.into_iter().map(|x| x as f64).collect()))
        }
        // vmean(ids) (#1143, operator 2026-11-15): the mean of the unit vectors `v` of a list of entities, as `vsum([unit(${e}['v']) for e in ids]) / n` computes it
        // (the unit in f64, the sum in f32 in list order, the division in f64), read one vector at a time; an id with no vector and a null id are skipped
        "vmean" => {
            argn(1)?;
            let V::List(ids) = &a[0] else { return Err(format!("vmean(ids): ids is a list of entities, got a {}", kind_of(&a[0]))) };
            let mut acc: Vec<f32> = vec![];
            let mut n = 0usize;
            for (i, x) in ids.iter().enumerate() {
                let id = match x { V::Ent(e) | V::Str(e) => e, V::None | V::Nil(_) => continue, v => return Err(format!("vmean(ids): item {i} is a {}, not an entity", kind_of(v))) };
                let v = w.attr(id, "v");
                let x = match &v {
                    V::None | V::Nil(_) => continue,
                    V::Error(r) => return Err(format!("vmean: the vector of {id} failed: {r}")),
                    V::List(_) => vec_of(&v).map_err(|e| format!("vmean: the vector of {id}: {e}"))?,
                    o => return Err(format!("vmean: the vector (v) of {id} is a {}, not a list of numbers", kind_of(o))),
                };
                let nx = norm(&x);
                let u: Vec<f64> = if nx > 1e-12 { x.iter().map(|p| p / nx).collect() } else { x };
                if n == 0 { acc = vec![0.0; u.len()]; }
                if u.len() != acc.len() { return Err(format!("vmean: the vector of {id} has dimension {}, the first has {}", u.len(), acc.len())); }
                for (s, p) in acc.iter_mut().zip(&u) { *s += 1.0f32 * (*p as f32); }
                n += 1;
            }
            if n == 0 { return Ok(V::nil(format!("empty: none of the {} ids has a vector (v)", ids.len()))); }
            if acc.iter().any(|x| !x.is_finite()) { return Err("vmean: not a finite number (an f32 overflowed)".into()); }
            Ok(floats(acc.into_iter().map(|s| s as f64 / n as f64).collect()))
        }
        // fold(init, [step for x in xs if keep]) is evaluated by `ev_fold` (its step is not evaluated before the call); reaching here means a wrong shape
        "fold" => Err(FOLD_USE.into()),
        // log(x) (#1143, operator 2026-11-15): the natural log, the f64 log rounded to f32 (two math libraries that differ in an f64's last bits agree); x a positive number
        "log" => {
            argn(1)?;
            let x = match &a[0] { V::Int(i) => *i as f64, V::Float(x) => *x, v => return Err(format!("log(x): x is a number, got a {}", kind_of(v))) };
            if !(x > 0.0) || !x.is_finite() { return Err(format!("log(x): x is a positive number, got {}", py_str(&a[0]))); }
            Ok(V::Float(x.ln() as f32 as f64))
        }
        // exp(x) (#1143, operator 2026-12-24): e to the x, the f64 exp rounded to f32 (as `log`); x a number; a result that is not a finite f32 is an Error (the engine takes no inf, no NaN), a very negative x is 0.0
        "exp" => {
            argn(1)?;
            let x = match &a[0] { V::Int(i) => *i as f64, V::Float(x) => *x, v => return Err(format!("exp(x): x is a number, got a {}", kind_of(v))) };
            let r = x.exp() as f32;
            if !r.is_finite() { return Err(format!("exp(x): the result is too large for a number, x is {}", py_str(&a[0]))); }
            Ok(V::Float(r as f64))
        }
        // cron_next(schedule, after) (#1143, operator 2026-12-27): the next epoch second strictly after `after` that matches the schedule (the cron pack's rules, `cron.rs`), or a null that says why
        "cron_next" => {
            argn(2)?;
            let t = match &a[0] { V::Str(t) => t.clone(), e @ (V::None | V::Nil(_)) => return Ok(e.clone()), v => return Err(format!("cron_next(schedule, after): the schedule is a text, got a {}", kind_of(v))) };
            let (after, int) = match &a[1] { V::Int(i) => (*i as f64, true), V::Float(x) => (*x, false), e @ (V::None | V::Nil(_)) => return Ok(e.clone()), v => return Err(format!("cron_next(schedule, after): after is an epoch second, got a {}", kind_of(v))) };
            Ok(match crate::cron::next(&t, after) { Ok(x) if int || !t.trim().starts_with('@') => V::Int(x as i64), Ok(x) => V::Float(x), Err(why) => V::nil(why) })
        }
        "abs" => { argn(1)?; match &a[0] { V::Int(i) => Ok(V::Int(i.abs())), V::Float(x) => Ok(V::Float(x.abs())), V::Bool(b) => Ok(V::Int(*b as i64)), v => Err(format!("abs(x) takes a number, got a {}", kind_word(v))) } }
        "min" => { if a.is_empty() { return Err("min(xs) takes a list (or several values): min([a, b]) or min(a, b)".into()); } extreme(&a, std::cmp::Ordering::Less) }
        "max" => { if a.is_empty() { return Err("max(xs) takes a list (or several values): max([a, b]) or max(a, b)".into()); } extreme(&a, std::cmp::Ordering::Greater) }
        "len" => { argn(1)?; match &a[0] { V::List(l) => Ok(V::Int(l.len() as i64)), V::Str(t) => Ok(V::Int(t.chars().count() as i64)), V::Dict(d) => Ok(V::Int(d.len() as i64)), V::None | V::Nil(_) => Ok(V::Int(0)), v => Err(format!("len(x) takes a list, a text or a dict, got a {}", kind_word(v))) } }
        // ---- text (the banner port; plain functions, no new syntax) ----
        "lower" => { argn(1)?; Ok(V::Str(text_of(&a[0])?.to_lowercase())) }
        "strip" => { argn(1)?; Ok(V::Str(text_of(&a[0])?.trim().to_string())) }
        "replace" => {
            argn(3)?;
            let (t, from, to) = (text_of(&a[0])?, text_of(&a[1])?, text_of(&a[2])?);
            Ok(V::Str(if from.is_empty() { t } else { t.replace(&from, &to) }))
        }
        "bytes" => { argn(1)?; match &a[0] { V::Str(t) => Ok(V::Int(t.len() as i64)), v => Err(format!("bytes(x) takes a text, got a {}", kind_word(v))) } }
        "startswith" => { argn(2)?; Ok(V::Bool(text_of(&a[0])?.starts_with(&text_of(&a[1])?))) }
        "endswith" => { argn(2)?; Ok(V::Bool(text_of(&a[0])?.ends_with(&text_of(&a[1])?))) }
        "lines" => { argn(1)?; Ok(V::List(text_of(&a[0])?.lines().map(|l| V::Str(l.to_string())).collect())) }
        // the keys of a dict, in the order it holds them; a read still pending is an empty list (as `pluck`)
        "dict" => { argn(1)?;
            let bad = || "dict(pairs): a list of [key, value] pairs whose keys are texts".to_string();
            match &a[0] {
                V::None | V::Nil(_) => Ok(V::Dict(vec![])),
                V::List(l) => {
                    let mut d: Vec<(String, V)> = vec![];
                    for p in l {
                        let V::List(kv) = p else { return Err(bad().into()) };
                        let (V::Str(k) | V::Ent(k), Some(v), 2) = (&kv[0], kv.get(1), kv.len()) else { return Err(bad().into()) };
                        match d.iter_mut().find(|(x, _)| x == k) { Some(e) => e.1 = v.clone(), None => d.push((k.clone(), v.clone())) }
                    }
                    Ok(V::Dict(d))
                }
                _ => Err(bad().into()),
            }
        }
        "split" => { argn(2)?; match (&a[0], &a[1]) {
            (V::Str(s), V::Str(sep)) if !sep.is_empty() => Ok(V::List(s.split(sep.as_str()).map(|p| V::Str(p.to_string())).collect())),
            (V::None, _) | (V::Nil(_), _) => Ok(V::List(vec![])),
            _ => Err("split(text, separator): two texts, the separator not empty".into()),
        } }
        "keys" => { argn(1)?; match &a[0] { V::Dict(d) => Ok(V::List(d.iter().map(|(k, _)| V::Str(k.clone())).collect())), V::None | V::Nil(_) => Ok(V::List(vec![])), _ => Err("keys(d): d is a dict".into()) } }
        "eval" => { argn(2)?; match (&a[0], &a[1]) { (V::Str(id), V::Str(src)) | (V::Ent(id), V::Str(src)) => Ok(w.eval_text(id, src)), (V::None, _) | (V::Nil(_), _) | (_, V::None) | (_, V::Nil(_)) => Ok(V::None), _ => Err("eval(entity, text): an entity (this) and a text (a block: locals, then the value)".into()) } }
        "reads" => { argn(1)?; match &a[0] { V::Str(id) | V::Ent(id) => Ok(w.reads(id)), V::None | V::Nil(_) => Ok(V::None), _ => Err("reads(eid): eid is an entity id".into()) } }
        "meta" => { argn(1)?; match &a[0] { V::Str(id) => Ok(w.meta(id)), V::None | V::Nil(_) => Ok(V::None), _ => Err("meta(eid): eid is an entity id".into()) } }
        "structure" => { argn(1)?; match &a[0] { V::Str(c) => Ok(w.structure(c)), V::None | V::Nil(_) => Ok(w.structure("")), _ => Err("structure(cls): cls is a class name ('' for every class)".into()) } }
        "changes" => { argn(1)?; let since = match &a[0] { V::Int(n) => *n, V::Float(f) => *f as i64, _ => 0 }; Ok(w.changes(since)) }
        // the transpiler of docs/python-c1f.md: the model's Python as the c1f the engine loads (its refusals, one per line, are the reason), and a pack's c1f shown as Python
        "py_to_c1f" => { if a.len() != 2 { argn(1)?; } let t = text_of(&a[0])?;
            let known = match a.get(1) { None => None, Some(V::List(l)) => Some(l.iter().filter_map(|x| match x { V::Str(s) => Some(s.clone()), _ => None }).collect::<Vec<_>>()), Some(_) => return Err("py_to_c1f(text, known): known is a list of property names".into()) };
            crate::pyc1f::python_to_c1f(&t, &crate::pyc1f::Options { known, exists: Some(crate::pyc1f::Exists(&|id: &str| matches!(w.meta(id), V::Dict(_)))), class_exists: Some(crate::pyc1f::ClassExists(&|c: &str| matches!(w.structure(c), V::Dict(_)))), ..Default::default() }).map(|o| V::Str(o.c1f)).or_else(|d| Ok(V::err(d.iter().map(crate::pyc1f::render).collect::<Vec<_>>().join("\n")))) }
        "c1f_to_py" => { argn(1)?; let t = text_of(&a[0])?; crate::pyc1f::c1f_to_python(&t).map(V::Str) }
        // an engine refusal of the c1f the seat made behind `header` lines of its own: each `line N` is the line of the Python
        "py_error" => { argn(3)?; let (py, msg) = (text_of(&a[0])?, text_of(&a[1])?); let head = match &a[2] { V::Int(n) => *n as usize, V::Float(f) => *f as usize, _ => return Err("py_error(python, message, header): header is a number of lines".into()) };
            Ok(V::Str(match crate::pyc1f::python_to_c1f(&py, &Default::default()) { Ok(o) => { let mut lines = vec![0; head]; lines.extend(o.lines); crate::pyc1f::engine_error(&msg, &lines) } Err(_) => msg })) }
        "words" => { argn(1)?; Ok(V::List(text_of(&a[0])?.split_whitespace().map(|w| V::Str(w.to_string())).collect())) }
        "spans" => {      // the tokenizer (#1143): [{start, end, text}] of a layer, offsets in chars (docs/semtext-and-legs.md)
            argn(2)?;
            let layer = text_of(&a[1])?;
            let l = crate::text::Layer::parse(&layer).ok_or_else(|| format!("spans(text, layer): the layer is one of {} (not {:?})", crate::text::Layer::NAMES, layer))?;
            Ok(V::List(crate::text::surfaces(&text_of(&a[0])?, l).into_iter().map(|(s, t)| V::Dict(vec![
                ("start".to_string(), V::Int(s.start as i64)), ("end".to_string(), V::Int(s.end as i64)), ("text".to_string(), V::Str(t))])).collect()))
        }
        "join" => {
            argn(2)?;
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("join(list, sep): a list".into()) };  // #1065: a pending read (None) is empty
            Ok(V::Str(l.iter().map(py_str).collect::<Vec<_>>().join(&text_of(&a[1])?)))
        }
        "head" => {
            argn(2)?;
            let n = match &a[1] { V::Int(n) => (*n).max(0) as usize, V::Float(f) => f.max(0.0) as usize, _ => return Err("head(text, n): n is a number".into()) };
            if let V::List(l) = &a[0] { return Ok(V::List(l.iter().take(n).cloned().collect())); }   // a list's first n
            Ok(V::Str(text_of(&a[0])?.chars().take(n).collect()))
        }
        "tail" => {      // the mirror of head: a text's last n characters, a list's last n
            argn(2)?;
            let n = match &a[1] { V::Int(n) => (*n).max(0) as usize, V::Float(f) => f.max(0.0) as usize, _ => return Err("tail(text, n): n is a number".into()) };
            if let V::List(l) = &a[0] { return Ok(V::List(l[l.len().saturating_sub(n)..].to_vec())); }
            let t: Vec<char> = text_of(&a[0])?.chars().collect();
            Ok(V::Str(t[t.len().saturating_sub(n)..].iter().collect()))
        }
        // ---- lists ----
        "sort_by" => {
            if a.len() < 2 || a.len() > 3 { return Err("sort_by(rows, key[, desc]): 2 or 3 arguments".into()); }
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("sort_by(rows, key, desc): rows is a list".into()) };  // #1065: a pending read (None) is empty
            let key = text_of(&a[1])?;
            let desc = a.get(2).map(truthy).unwrap_or(false);
            let field = |v: &V| -> V { match v { V::Dict(d) => d.iter().find(|(k, _)| *k == key).map(|(_, x)| x.clone()).unwrap_or(V::None), _ => V::None } };
            let mut out = l.clone();
            // None first going up, last going down; ties keep their order
            out.sort_by(|x, y| {
                let o = cmp_total(&field(x), &field(y));
                if desc { o.reverse() } else { o }
            });
            Ok(V::List(out))
        }
        // ordered(class, prop[, desc][, limit]) (#1143, docs/field-as-derivation.md): the entities of `class`, ordered by the value
        // of `prop` (ascending by default, descending when `desc` is true), at most `limit` of them. A hot primitive: one call names
        // the order the packs would otherwise sort for themselves. (An incremental index under it is a later slice.) Ties keep the
        // `instances` order. A `desc` truthy, a `limit` a whole number (a null limit = all).
        "ordered" => {
            if a.len() < 2 || a.len() > 4 { return Err("ordered(class, prop[, desc][, limit]): 2 to 4 arguments".into()); }
            let cls = text_of(&a[0])?;
            let prop = text_of(&a[1])?;
            let desc = a.get(2).map(truthy).unwrap_or(false);
            let limit = match a.get(3) {
                None => None,
                Some(V::Int(n)) => Some((*n).max(0) as usize),
                Some(V::Float(x)) => Some(x.max(0.0) as usize),
                Some(v) if nullish(v) => None,
                Some(v) => return Err(format!("ordered: limit is a number, got a {}", kind_of(v))),
            };
            let ids: Vec<String> = match w.host("instances", &[V::Str(cls.clone())]) {
                Some(Ok(V::List(l))) => l.into_iter().filter_map(|v| match v { V::Ent(e) | V::Str(e) => Some(e), _ => None }).collect(),
                Some(Ok(x)) => return Err(format!("ordered: instances({cls}) answered a {}, not a list", kind_of(&x))),
                Some(Err(e)) => return Err(e),
                None => return Err(format!("ordered: this evaluation cannot list instances('{cls}')")),
            };
            let mut rows: Vec<(V, String)> = ids.into_iter().map(|e| (w.attr(&e, &prop), e)).collect();
            rows.sort_by(|x, y| { let o = cmp_total(&x.0, &y.0); if desc { o.reverse() } else { o } });   // stable: ties keep the instances order
            Ok(V::List(rows.into_iter().take(limit.unwrap_or(usize::MAX)).map(|(_, e)| V::Ent(e)).collect()))
        }
        // by_value(class, prop, value) (#1143, docs/field-as-derivation.md): the entities of `class` whose `prop` equals `value`
        // (a list prop matches when it holds `value`). One call for a filter packs would otherwise run over every instance.
        "by_value" => {
            if a.len() != 3 { return Err("by_value(class, prop, value): 3 arguments".into()); }
            let cls = text_of(&a[0])?;
            let prop = text_of(&a[1])?;
            let want = &a[2];
            let ids: Vec<String> = match w.host("instances", &[V::Str(cls.clone())]) {
                Some(Ok(V::List(l))) => l.into_iter().filter_map(|v| match v { V::Ent(e) | V::Str(e) => Some(e), _ => None }).collect(),
                Some(Ok(x)) => return Err(format!("by_value: instances({cls}) answered a {}, not a list", kind_of(&x))),
                Some(Err(e)) => return Err(e),
                None => return Err(format!("by_value: this evaluation cannot list instances('{cls}')")),
            };
            let hit = |v: &V| match v { V::List(l) => l.iter().any(|x| cmp_total(x, want) == std::cmp::Ordering::Equal), _ => cmp_total(v, want) == std::cmp::Ordering::Equal };
            Ok(V::List(ids.into_iter().filter(|e| hit(&w.attr(e, &prop))).map(V::Ent).collect()))
        }
        // count_by(class, prop) (#1143, docs/field-as-derivation.md): {value: count} over the entities of `class` — a maintained
        // aggregate's shape, one call for the tally packs compute with a fold.
        "count_by" => {
            if a.len() != 2 { return Err("count_by(class, prop): 2 arguments".into()); }
            let cls = text_of(&a[0])?;
            let prop = text_of(&a[1])?;
            let ids: Vec<String> = match w.host("instances", &[V::Str(cls.clone())]) {
                Some(Ok(V::List(l))) => l.into_iter().filter_map(|v| match v { V::Ent(e) | V::Str(e) => Some(e), _ => None }).collect(),
                Some(Ok(x)) => return Err(format!("count_by: instances({cls}) answered a {}, not a list", kind_of(&x))),
                Some(Err(e)) => return Err(e),
                None => return Err(format!("count_by: this evaluation cannot list instances('{cls}')")),
            };
            let key = |v: &V| -> String { match v { V::Str(s) => s.clone(), V::Int(n) => n.to_string(), V::Float(f) => f.to_string(), V::Bool(b) => b.to_string(), V::Ent(e) => e.clone(), V::None | V::Nil(_) => "null".to_string(), other => format!("{other:?}") } };
            let mut m: std::collections::BTreeMap<String, i64> = Default::default();
            for e in ids { *m.entry(key(&w.attr(&e, &prop))).or_insert(0) += 1; }
            Ok(V::Dict(m.into_iter().map(|(k, n)| (k, V::Int(n))).collect()))
        }
        "unspeak" => {
            // speakers.strip_speaker_lines, rule for rule: leading whitespace, a speaker tag -- "[user: X]",
            // "[HA user: X]" (X: 1..80 characters, no ']' or newline) or "[user#<id>: X]" (id: [a-z0-9][a-z0-9-]{0,79})
            // -- then spaces or tabs and one optional newline; again while one leads
            argn(1)?;
            let mut t = text_of(&a[0])?;
            loop {
                let s = t.trim_start();
                let Some(rest) = s.strip_prefix('[') else { return Ok(V::Str(t)) };
                let Some(close) = rest.find(']') else { return Ok(V::Str(t)) };
                let inner = &rest[..close];
                if inner.contains('\n') { return Ok(V::Str(t)); }
                let ok = match inner.split_once(": ") {
                    Some((who, name)) => !name.is_empty() && name.chars().count() <= 80 && (who == "user" || who == "HA user"
                        || who.strip_prefix("user#").map_or(false, |id| {
                            let mut cs = id.chars();
                            matches!(cs.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit()) && id.chars().count() <= 80
                                && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                        })),
                    None => false,
                };
                if !ok { return Ok(V::Str(t)); }
                let after = rest[close + 1..].trim_start_matches([' ', '\t']);
                t = after.strip_prefix('\n').unwrap_or(after).to_string();
            }
        }
        "before" => { argn(2)?; let (t, sep) = (text_of(&a[0])?, text_of(&a[1])?); Ok(V::Str(t.split_once(sep.as_str()).map(|(x, _)| x.to_string()).unwrap_or(t))) }
        "after" => { argn(2)?; let (t, sep) = (text_of(&a[0])?, text_of(&a[1])?); Ok(V::Str(t.split_once(sep.as_str()).map(|(_, y)| y.to_string()).unwrap_or_default())) }
        "pluck" => {
            // a column of rows: [row[key] for row in rows]
            argn(2)?;
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("pluck(rows, key): rows is a list".into()) };  // #1065: a pending read (None) is empty
            let key = text_of(&a[1])?;
            Ok(V::List(l.iter().map(|r| match r { V::Dict(d) => d.iter().find(|(x, _)| *x == key).map(|(_, y)| y.clone()).unwrap_or(V::None), _ => V::None }).collect()))
        }
        "distinct" => {
            argn(1)?;
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("distinct(list): a list".into()) };  // #1065: a pending read (None) is empty
            let mut out: Vec<V> = vec![];
            for x in l { if !out.iter().any(|y| py_eq(y, x)) { out.push(x.clone()); } }
            Ok(V::List(out))
        }
        "group_by" => {
            // rows grouped by a key, in first-seen order: [{key, rows}]; with sums (#1143), each group also holds the total of each named column
            if a.len() < 2 || a.len() > 3 { return Err("group_by(rows, key, sums?): 2 or 3 arguments".into()); }
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("group_by(rows, key): rows is a list".into()) };  // #1065: a pending read (None) is empty
            let key = text_of(&a[1])?;
            let sums: Vec<String> = match a.get(2) {
                None => vec![],
                Some(V::List(s)) => s.iter().map(|x| match x {
                    V::Str(c) if c == "key" || c == "rows" => Err(format!("group_by: a group already holds {c:?}: sum another column")),
                    V::Str(c) => Ok(c.clone()),
                    v => Err(format!("group_by(rows, key, sums): sums is a list of column names, got a {}", kind_of(v))),
                }).collect::<Result<_, Err>>()?,
                Some(v) => return Err(format!("group_by(rows, key, sums): sums is a list of column names, got a {}", kind_of(v))),
            };
            let mut groups: Vec<(V, Vec<V>)> = vec![];
            let mut by_text: HashMap<String, usize> = HashMap::new();   // a text key finds its group at once (a text equals only a text); any other key scans the groups
            for r in l {
                let k = match r { V::Dict(d) => d.iter().find(|(x, _)| *x == key).map(|(_, y)| y.clone()).unwrap_or(V::None), _ => V::None };
                if let V::Str(t) = &k {
                    match by_text.get(t) { Some(&i) => groups[i].1.push(r.clone()), None => { by_text.insert(t.clone(), groups.len()); groups.push((k, vec![r.clone()])); } }
                    continue;
                }
                match groups.iter_mut().find(|(g, _)| !matches!(g, V::Str(_)) && py_eq(g, &k)) { Some(g) => g.1.push(r.clone()), None => groups.push((k, vec![r.clone()])) }
            }
            let mut out = Vec::with_capacity(groups.len());
            for (k, rows) in groups {
                let mut d = vec![("key".to_string(), k), ("rows".to_string(), V::None)];
                for c in &sums {
                    // in row order, from 0: whole numbers stay whole until a float joins (as Python's sum)
                    let mut t = V::Int(0);
                    for r in &rows {
                        let x = match r { V::Dict(rd) => rd.iter().find(|(n, _)| n == c).map(|(_, y)| y.clone()).unwrap_or(V::None), _ => V::None };
                        t = match (&t, &x) {
                            (V::Int(p), V::Int(q)) => V::Int(p.checked_add(*q).ok_or_else(|| format!("group_by: the sum of {c:?} overflowed"))?),
                            (_, V::Int(_) | V::Float(_)) => V::Float(numf(&t).unwrap() + numf(&x).unwrap()),
                            _ => return Err(format!("group_by: the column {c:?} of a row of the group {} is not a number (got a {})", py_str(&d[0].1), kind_of(&x))),
                        };
                    }
                    d.push((c.clone(), t));
                }
                d[1].1 = V::List(rows);
                out.push(V::Dict(d));
            }
            Ok(V::List(out))
        }
        "concat" => {
            // lists joined end to end (`+` on lists is vector addition: lists are vectors)
            let mut out = vec![];
            for x in a.iter() { match x { V::List(l) => out.extend(l.iter().cloned()), V::None | V::Nil(_) => {}, _ => return Err("concat(list, ...): lists".into()) } }
            Ok(V::List(out))
        }
        "fit" => {
            // the banner's budget (conv_banner.render): rows {text, prio, slot}; lower prio kept first, each line
            // costs len(text) + 1, a line that does not fit is skipped (a later shorter one may); page order = slot
            if a.len() < 2 || a.len() > 3 { return Err("fit(rows, budget[, used]): 2 or 3 arguments".into()); }
            let none: Vec<V> = Vec::new(); let l: &Vec<V> = match &a[0] { V::List(l) => l, V::None | V::Nil(_) => &none, _ => return Err("fit(rows, budget): rows is a list".into()) };  // #1065: a pending read (None) is empty
            let budget = match &a[1] { V::Int(n) => *n as f64, V::Float(f) => *f, _ => return Err("fit(rows, budget): budget is a number".into()) };
            let get = |v: &V, k: &str| -> V { match v { V::Dict(d) => d.iter().find(|(x, _)| x == k).map(|(_, y)| y.clone()).unwrap_or(V::None), _ => V::None } };
            let num = |v: V| -> f64 { match v { V::Int(n) => n as f64, V::Float(f) => f, _ => 0.0 } };
            // optional {head, head_slot}: a group's heading (DECIDED:), costed and shown once, with its first kept line
            let mut rows: Vec<(f64, f64, String, String, f64)> = l.iter().map(|r| (num(get(r, "prio")), num(get(r, "slot")), py_str(&get(r, "text")),
                match get(r, "head") { V::Str(h) => h, _ => String::new() }, num(get(r, "head_slot")))).collect();
            rows.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.total_cmp(&y.1)));
            let mut used = match a.get(2) { Some(V::Int(n)) => *n as f64, Some(V::Float(f)) => *f, _ => 0.0 };
            let mut kept: Vec<(f64, String)> = vec![];
            let mut heads: std::collections::HashSet<String> = Default::default();
            for (_, slot, t, head, hslot) in rows {
                let mut cost = t.chars().count() as f64 + 1.0;
                let new_head = !head.is_empty() && !heads.contains(&head);
                if new_head { cost += head.chars().count() as f64 + 1.0; }
                if used + cost > budget { continue; }
                used += cost;
                if new_head { heads.insert(head.clone()); kept.push((hslot, head)); }
                kept.push((slot, t));
            }
            kept.sort_by(|x, y| x.0.total_cmp(&y.0));
            Ok(V::List(kept.into_iter().map(|(_, t)| V::Str(t)).collect()))
        }
        "clip" => {
            // conv_banner._clip: whitespace collapsed; longer than n: cut to n - 3, stripped, then "..."
            argn(2)?;
            let n = match &a[1] { V::Int(n) => (*n).max(1) as usize, V::Float(f) => f.max(1.0) as usize, _ => return Err("clip(text, n): n is a number".into()) };
            let t = text_of(&a[0])?.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.chars().count() <= n { return Ok(V::Str(t)); }
            let cut: String = t.chars().take(n.saturating_sub(3).max(1)).collect();
            Ok(V::Str(format!("{}...", cut.trim_end())))
        }
        "ago" => {
            // conv_banner.age: a record's age in the operator's buckets ('' with no time)
            argn(2)?;
            let num = |v: &V| -> Option<f64> { match v { V::Int(n) => Some(*n as f64), V::Float(f) => Some(*f), V::Str(s) => s.parse().ok(), _ => None } };
            let (Some(ts), Some(now)) = (num(&a[0]).or_else(|| epoch_of(&a[0])), num(&a[1])) else { return Ok(V::Str(String::new())) };
            Ok(V::Str(crate::clock::ago(ts, now)))
        }
        // plain(text): the text a quote is compared in (convgraph._norm): lowercase; letters, digits and _ # . / : - stay,
        // everything else is a space; runs of spaces collapse
        "plain" => {
            argn(1)?;
            let t = match &a[0] { V::None | V::Nil(_) => String::new(), v => text_of(v)? };
            let mapped: String = t.to_lowercase().chars().map(|c| if c.is_alphanumeric() || "_#./:-".contains(c) { c } else { ' ' }).collect();
            Ok(V::Str(mapped.split_whitespace().collect::<Vec<_>>().join(" ")))
        }
        // num(x): a number from a number or a numeric text (whole -> int, else float); anything else, a bool, nan, inf: none
        "num" => {
            argn(1)?;
            Ok(match &a[0] {
                V::Int(i) => V::Int(*i),
                V::Float(f) if f.is_finite() => V::Float(*f),
                V::Str(t) => {
                    let t = t.trim();
                    if let Ok(i) = t.parse::<i64>() { V::Int(i) }
                    else { match t.parse::<f64>() { Ok(f) if f.is_finite() => V::Float(f), _ => V::None } }
                }
                _ => V::None,
            })
        }
        "epoch" => { argn(1)?; Ok(match &a[0] { V::Int(n) => V::Float(*n as f64), V::Float(f) => V::Float(*f), v => epoch_of(v).map(V::Float).unwrap_or(V::None) }) }
        // ---- time ----
        "localtime" => { argn(1)?; let ts = match &a[0] { V::Int(n) => *n as f64, V::Float(f) => *f, _ => return Err("localtime(ts): a number".into()) }; Ok(crate::clock::local(ts)) }
        "json" => { argn(1)?; match &a[0] { V::Str(t) => Ok(serde_json::from_str::<serde_json::Value>(t).map(|j| from_json(&j)).unwrap_or_else(|e| V::err(format!("not-json: {e}")))), V::None | V::Nil(_) => Ok(V::None), _ => Err("json(text): a string".into()) } }
        "str" => { argn(1)?; Ok(V::Str(match &a[0] { V::Str(t) => t.clone(), V::List(_) | V::Dict(_) => to_json_shown(&a[0])?.to_string(), v => py_str(v) })) }
        "referencing" => {
            argn(2)?;
            let e = match &a[0] { V::Ent(e) | V::Str(e) => e.clone(), _ => return Ok(V::List(vec![])) };
            Ok(V::List(w.refs(&e, &py_str(&a[1])).into_iter().map(V::Ent).collect()))
        }
        _ => match w.host(f, &a) { Some(r) => r, None => Err(format!("`{}` is not a built-in function; the built-ins are listed in docs/cliffvm.md", f)) },
    }
}

/// "YYYY-MM-DDTHH:MM:SSZ" (UTC, as the ledgers write it) -> seconds since 1970, or a number as it is.
fn epoch_of(v: &V) -> Option<f64> {
    let s = match v { V::Str(s) => s.trim().to_string(), V::Int(n) => return Some(*n as f64), V::Float(f) => return Some(*f), _ => return None };
    if let Ok(x) = s.parse::<f64>() { return Some(x); }
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') { return None; }
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 12) } else { (y, mo) };
    let days = 365 * y2 + y2 / 4 - y2 / 100 + y2 / 400 + (153 * (m2 - 3) + 2) / 5 + d - 719469;
    Some((days * 86400 + h * 3600 + mi * 60 + se) as f64)
}

fn text_of(v: &V) -> Result<String, Err> {
    match v { V::Str(s) => Ok(s.clone()), V::None | V::Nil(_) => Ok(String::new()), V::Error(r) => Err(r.text()), V::Ent(e) => Ok(reason_text(e).unwrap_or_else(|| e.clone())), V::List(_) | V::Dict(_) => Err(format!("expected a text, got a {}", kind_word(v))), v => Ok(py_str(v)) }
}

pub fn py_str(v: &V) -> String {
    match v {
        V::None | V::Nil(_) => "None".into(), V::Error(r) => format!("Error: {r}"), V::Bool(b) => if *b { "True".into() } else { "False".into() },
        V::Int(i) => i.to_string(), V::Float(f) => format!("{:?}", f), V::Str(s) => s.clone(),
        V::Ent(e) => reason_text(e).unwrap_or_else(|| e.clone()), _ => format!("{:?}", v),
    }
}

/// The pronouns a bare name can mean (#1101): with no variable of that name, one resolves through the host's context
/// stack (turn frame -> entered frames -> chat -> person) to the entity (or entities, for `they`) it stands for.
pub const PRONOUNS: [&str; 9] = ["it", "that", "they", "them", "these", "those", "he", "him", "she"];

fn pronoun(name: &str, w: &dyn World) -> Result<V, Err> {
    if !PRONOUNS.contains(&name) && name != "her" { return Err(format!("unbound name {:?}", name)); }
    let ent = |v: V| match v { V::Str(e) => V::Ent(e), o => o };
    match w.host("pronoun", &[V::Str(name.to_string())]) {
        Some(Ok(V::List(l))) if !l.is_empty() => Ok(V::List(l.into_iter().map(ent).collect())),
        Some(Ok(V::Str(e))) if !e.is_empty() => Ok(V::Ent(e)),
        Some(Err(e)) => Err(e),
        _ => Err(format!("the pronoun {:?} is not bound here (nothing in the turn, the entered frames, the chat or the person is it)", name)),
    }
}

/// `v is <name>`: a value kind by its spelling, else a class of an entity.
fn is_kind(v: &V, name: &str, w: &dyn World) -> bool {
    match (name, v) {
        ("Num", V::Int(_) | V::Float(_)) | ("Error", V::Error(_)) | ("Int", V::Int(_)) | ("Float", V::Float(_)) | ("Text", V::Str(_)) | ("Bool", V::Bool(_)) | ("List", V::List(_)) | ("Dict", V::Dict(_)) => true,
        ("Error", V::Ent(e)) => w.is_class(e, "Error"),   // the class a failed entity carries (the value kind above is for values)
        (n, _) if VALUE_KINDS.contains(&n) => false,
        (cls, V::Ent(e)) => w.is_class(e, cls),
        _ => false,
    }
}

/// The kind of a value as a reader says it: a number is a number whether it has a fraction or not.
pub(crate) fn kind_word(v: &V) -> &'static str { match v { V::Int(_) | V::Float(_) => "number", _ => kind_of(v) } }

fn kind_of(v: &V) -> &'static str {
    match v { V::None | V::Nil(_) => "none", V::Error(_) => "error", V::Bool(_) => "bool", V::Int(_) => "int", V::Float(_) => "float", V::Str(_) => "text",
              V::List(_) => "list", V::Dict(_) => "dict", V::Ent(_) => "entity", V::Ref(..) => "ref" }
}

/// Evaluate within the step budget (`Budget`): over it, the error is `budget exceeded (N steps)`. Time limits nothing.
pub fn eval(n: &Node, env: &HashMap<String, V>, w: &dyn World) -> Result<V, Err> {
    let mut m = Meter { b: Budget::new(), depth: 0, locals: None };
    let r = ev(n, &Env::root(env), w, &mut m);
    crate::stats::add_steps(m.b.used());
    r
}

/// `eval`, and the locals the block bound while it ran (in order): what `Why` prints.
pub fn eval_locals(n: &Node, env: &HashMap<String, V>, w: &dyn World) -> (Result<V, Err>, Vec<(String, V)>) {
    let mut m = Meter { b: Budget::new(), depth: 0, locals: Some(vec![]) };
    let r = ev(n, &Env::root(env), w, &mut m);
    crate::stats::add_steps(m.b.used());
    (r, m.locals.unwrap_or_default())
}

/// The names an evaluation sees: the caller's map, then the scopes a `let` or a comprehension opens over it (innermost last). A scope holds only ITS OWN bindings:
/// opening one copies nothing of the enclosing ones.
pub struct Env<'a> { root: Option<&'a HashMap<String, V>>, parent: Option<&'a Env<'a>>, vars: Vec<(String, V)> }
impl<'a> Env<'a> {
    fn root(m: &'a HashMap<String, V>) -> Env<'a> { Env { root: Some(m), parent: None, vars: vec![] } }
    fn child(p: &'a Env<'a>) -> Env<'a> { Env { root: None, parent: Some(p), vars: vec![] } }
    fn get(&self, name: &str) -> Option<&V> {
        if let Some((_, v)) = self.vars.iter().rev().find(|(k, _)| k == name) { return Some(v); }
        match (self.parent, self.root) { (Some(p), _) => p.get(name), (None, Some(r)) => r.get(name), _ => None }
    }
}

fn ev(n: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    m.b.charge(1)?;
    if m.depth >= EVAL_DEPTH_MAX { return Err(format!("nested more than {} deep", EVAL_DEPTH_MAX)); }
    m.depth += 1;
    let r = ev_node(n, env, w, m);
    m.depth -= 1;
    r
}

fn ev_node(n: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    // each arm with real work is its own function: this frame stays small, so a deep expression costs little stack
    match n {
        Node::Const(v) => Ok(v.clone()),
        Node::Name(s) => match env.get(s) { Some(v) => Ok(v.clone()), None => pronoun(s, w) },
        Node::List(_) | Node::Dict(_) | Node::And(_) | Node::Or(_) | Node::Not(_) | Node::If(..) | Node::Is(..) => ev_seq(n, env, w, m),
        Node::Attr(b, a) => ev_attr(b, a, env, w, m),
        Node::Index(b, i) => ev_index(b, i, env, w, m),
        Node::Bin(..) => ev_bin(n, env, w, m),
        Node::Let(..) => ev_let(n, env, w, m),
        Node::Neg(a) => ev_neg(a, env, w, m),
        Node::Compare(a, ops) => ev_compare(a, ops, env, w, m),
        Node::Comp(elt, var, iter, cond) => ev_comp(elt, var, iter, cond, env, w, m),
        Node::Match(sp) => ev_match(sp, env, w, m),
        Node::Call(f, args) => ev_call(f, args, env, w, m),
        Node::Ent(parts) => ev_ent(parts, env, w, m),
        Node::Dyn(e) => match ev(e, env, w, m)? {
            V::Str(id) if !id.is_empty() => Ok(V::Ent(id)),
            v @ (V::Ent(_) | V::Dict(_)) => Ok(v),   // a dict stays a dict (`${d}['k']` is its key, as the removed `prop(d, 'k')` read it)
            // a list of ids: the list of those entities, so `[name]` after it reads that property of every one (`index_value`: one step however long the list)
            V::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (i, x) in items.into_iter().enumerate() {
                    out.push(match x {
                        V::Str(id) if !id.is_empty() => V::Ent(id),
                        v @ (V::Ent(_) | V::Dict(_) | V::None | V::Nil(_)) => v,
                        e @ V::Error(_) => return Ok(e),
                        v => return Err(format!("${{...}}: item {i} is a {}, not an entity id", kind_of(&v))),
                    });
                }
                Ok(V::List(out))
            }
            v @ (V::None | V::Nil(_) | V::Error(_)) => Ok(v),
            _ => Ok(V::None),   // a number, a bool or a list names no entity: a null, as the removed `prop(x, 'k')` read it
        },
        Node::Ctor(c, _) => Err(format!("a constructor creates the entity on the left of a write: write `<entity> = {}(name: value)`", c)),
    }
}

#[inline(never)]
fn ev_seq(n: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    match n {
        Node::List(v) => Ok(V::List(v.iter().map(|x| ev(x, env, w, m)).collect::<Result<_, _>>()?)),
        Node::Dict(v) => Ok(V::Dict(v.iter().map(|(k, x)| Ok((k.clone(), ev(x, env, w, m)?))).collect::<Result<_, Err>>()?)),
        Node::Not(a) => { let v = ev(a, env, w, m)?; if let V::Error(_) = v { return Ok(v); } Ok(V::Bool(!truthy(&v))) }
        // an Error operand is the answer (a default or a short-circuit must not hide a failure)
        Node::And(v) => { let mut last = V::Bool(true); for x in v { last = ev(x, env, w, m)?; if matches!(last, V::Error(_)) || !truthy(&last) { return Ok(last); } } Ok(last) }
        Node::Or(v) => { let mut last = V::Bool(false); for x in v { last = ev(x, env, w, m)?; if matches!(last, V::Error(_)) || truthy(&last) { return Ok(last); } } Ok(last) }
        // a condition over an Error is that Error: neither arm can be chosen (an `else` would silently hide it)
        Node::If(a, c, b) => { let cv = ev(c, env, w, m)?; if let V::Error(_) = cv { return Ok(cv); } if truthy(&cv) { ev(a, env, w, m) } else { ev(b, env, w, m) } }
        Node::Is(a, names, neg) => { let v = ev(a, env, w, m)?; Ok(V::Bool(names.iter().all(|n| is_kind(&v, n, w)) != *neg)) }
        _ => unreachable!(),
    }
}

#[inline(never)]
fn ev_attr(b: &Node, a: &String, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    match ev(b, env, w, m)? {
        V::Ent(e) => { if a.starts_with('_') { return Err(format!("no attribute {:?}", a)); } Ok(w.attr(&e, a)) }
        // UNIFORM ACCESS: `d.k` is `d['k']` -- a dict reads by key under either syntax (the same as `index_value`)
        V::Dict(d) => Ok(d.iter().find(|(x, _)| *x == *a).map(|(_, v)| v.clone()).unwrap_or(V::None)),
        // the entities of a list (`${ids}.name`): that property of each, as `${ids}[name]`
        l @ V::List(_) => index_value(l, V::Str(a.clone()), w),
        V::Nil(r) => Ok(V::Nil(r)),
        e @ V::Error(_) => Ok(e),
        V::None => Ok(V::absent(format!(".{} of an absent value", a))),
        v => Err(format!("a {} has no attribute {:?}: attributes (and dict keys) are read on entities and dicts; a text, number or bool is read directly -- to read an entity's property write ['{}']", kind_of(&v), a, a)),
    }
}

/// a long `a + b + c ...` is a deep left spine: walk it as a loop, not by recursion
#[inline(never)]
fn ev_bin(n: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    let mut ops: Vec<(Op, &Node)> = vec![];
    let mut cur = n;
    while let Node::Bin(op, a, b) = cur { ops.push((*op, &**b)); cur = &**a; }
    let mut acc = ev(cur, env, w, m)?;
    for (op, b) in ops.into_iter().rev() {
        m.b.charge(1)?;
        let y = ev(b, env, w, m)?;
        acc = arith(op, &acc, &y)?;
    }
    Ok(acc)
}

#[inline(never)]
fn ev_let(n: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    let mut env2 = Env::child(env);
    let mut cur = n;
    while let Node::Let(name, val, rest) = cur {
        let v = ev(val, &env2, w, m)?;
        if let Some(l) = m.locals.as_mut() { l.push((name.clone(), v.clone())); }
        env2.vars.push((name.clone(), v));
        cur = &**rest;
    }
    ev(cur, &env2, w, m)
}

/// An entity literal's id: its text, each `[key]` appended as `:<key>`. A key is an integer or text; a null key is the null it was
/// (its reason kept), any other kind is a reasoned null (`error: ...`): the entity is not named, so nothing is created.
#[inline(never)]
fn ev_ent(parts: &[EntPart], env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    let mut id = String::new();
    for p in parts {
        match p {
            EntPart::Lit(t) => id.push_str(t),
            EntPart::Key(n) => match ev(n, env, w, m)? {
                V::Int(i) => { id.push(':'); id.push_str(&i.to_string()); }
                V::Str(t) if !t.is_empty() => { id.push(':'); id.push_str(&t); }
                V::Nil(r) => return Ok(V::Nil(r)),
                e @ V::Error(_) => return Ok(e),
                V::None => return Ok(V::err(format!("the key of {} is null", id))),
                V::Str(_) => return Ok(V::err(format!("the key of {} is empty text", id))),
                v => return Ok(V::err(format!("the key of {} is an integer or text, got a {}", id, kind_of(&v)))),
            },
        }
    }
    Ok(V::Ent(id))
}

#[inline(never)]
fn ev_neg(a: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    match ev(a, env, w, m)? {
        V::List(l) => Ok(floats(vec_of(&V::List(l))?.into_iter().map(|x| -x).collect())),
        V::Int(i) => Ok(V::Int(-i)),
        V::Float(f) => Ok(V::Float(-f)),
        e @ V::Error(_) => Ok(e),
        v => if let Some(n) = null_of(&[&v], "negation") { Ok(n) } else { Err(format!("negation: expected a number, got a {}", kind_word(&v))) },
    }
}

#[inline(never)]
fn ev_index(b: &Node, i: &Node, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
            let base = ev(b, env, w, m)?;
            let idx = ev(i, env, w, m)?;
            index_value(base, idx, w)
        }

/// `base[idx]`: a list by its index (negative from the end), a dict by its key, an entity by a property name; a miss is a null
fn index_value(base: V, idx: V, w: &dyn World) -> Result<V, Err> {
            match (base, idx) {
                (e @ V::Error(_), _) | (_, e @ V::Error(_)) => Ok(e),
                (V::Nil(r), _) => Ok(V::Nil(r)),
                (_, V::Nil(r)) => Ok(V::Nil(r)),
                (V::None, _) => Ok(V::None),
                (V::List(l), V::Int(k)) => {
                    let n = l.len() as i64;
                    let at = if k < 0 { k + n } else { k };
                    Ok(if at >= 0 && at < n { l[at as usize].clone() } else { V::None })
                }
                (V::Dict(d), V::Str(k)) => Ok(d.iter().find(|(x, _)| *x == k).map(|(_, v)| v.clone()).unwrap_or(V::None)),
                // a list of values indexed by a list (`${ids}.name[at]`): the i-th value takes at[i], a list by its index and a dict by its key; a miss, a null value or a null index is a null
                (V::List(l), V::List(at)) => {
                    if l.len() != at.len() { return Err(format!("{} values and {} indexes (one index per value)", l.len(), at.len())); }
                    let mut out = Vec::with_capacity(l.len());
                    for (i, (v, k)) in l.into_iter().zip(at.into_iter()).enumerate() {
                        out.push(match (&v, &k) {
                            (_, V::List(_) | V::Dict(_) | V::Float(_) | V::Bool(_)) => return Err(format!("index {i} is a {}, not an index (a whole number or a key)", kind_of(&k))),
                            (V::Error(_), _) => v,
                            (V::None | V::Nil(_), _) | (_, V::None | V::Nil(_)) => V::None,
                            _ => match index_value(v, k, w) { Ok(x) => x, Err(e) => return Err(format!("item {i}: {e}")) },
                        });
                    }
                    Ok(V::List(out))
                }
                // a list of entities (what `${ids}` makes) indexed by a name: that property of each, in one step
                (V::List(l), V::Str(k)) if l.iter().all(|x| matches!(x, V::Ent(_) | V::Dict(_) | V::None | V::Nil(_))) => {
                    if k.starts_with('_') { return Err(format!("no attribute {:?}", k)); }
                    Ok(V::List(l.iter().map(|x| match x {
                        V::Ent(e) => w.attr(e, &k),
                        V::Dict(d) => d.iter().find(|(x, _)| *x == k).map(|(_, v)| v.clone()).unwrap_or(V::None),
                        v => v.clone(),
                    }).collect()))
                }
                (V::Ent(e), V::Str(k)) => { if k.starts_with('_') { return Err(format!("no attribute {:?}", k)); } Ok(w.attr(&e, &k)) }
                (V::Str(_), i) => Err(format!("a text is a single value and cannot be indexed (by a {}): read it directly", kind_of(&i))),
                (b, i) => Err(format!("cannot index a {} by a {}", kind_of(&b), kind_of(&i))),
            }
        }

#[inline(never)]
fn ev_compare(a: &Node, ops: &[(Cmp, Node)], env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
            let mut left = ev(a, env, w, m)?;
            for (op, rn) in ops {
                let right = ev(rn, env, w, m)?;
                // `x == None` / `x != None` is the one comparison that reads an Error: it is not a null (False / True)
                let null_test = matches!(op, Cmp::Eq | Cmp::Ne) && matches!((&left, &right), (V::Error(_), V::None | V::Nil(_)) | (V::None | V::Nil(_), V::Error(_)));
                if !null_test { if let Some(e) = first_error(&[&left, &right]) { return Ok(e); } }
                let ok = match op {
                    Cmp::Eq => Some(py_eq(&left, &right)),
                    Cmp::Ne => Some(!py_eq(&left, &right)),
                    Cmp::Lt => py_cmp(&left, &right).map(|o| o.is_lt()),
                    Cmp::Le => py_cmp(&left, &right).map(|o| o.is_le()),
                    Cmp::Gt => py_cmp(&left, &right).map(|o| o.is_gt()),
                    Cmp::Ge => py_cmp(&left, &right).map(|o| o.is_ge()),
                    Cmp::In => contains(&left, &right),
                    Cmp::NotIn => contains(&left, &right).map(|x| !x),
                };
                if ok != Some(true) { return Ok(V::Bool(false)); }
                left = right;
            }
            Ok(V::Bool(true))
        }

#[inline(never)]
fn ev_comp(elt: &Node, var: &String, iter: &Node, cond: &Option<Box<Node>>, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
            let xs = match ev(iter, env, w, m)? { V::List(l) => l, V::None | V::Nil(_) => vec![], e @ V::Error(_) => return Ok(e), v => return Err(format!("a comprehension runs over a list, got a {}", kind_word(&v))) };
            let mut out = Vec::new();
            let mut env2 = Env::child(env);   // a scope over the enclosing one: the enclosing bindings (a local holding a long list) are looked up, never copied per iteration
            env2.vars.push((var.clone(), V::None));
            for x in xs {
                env2.vars[0].1 = x;
                if let Some(c) = cond { let cv = ev(c, &env2, w, m)?; if let V::Error(_) = cv { return Ok(cv); } if !truthy(&cv) { continue; } }
                out.push(ev(elt, &env2, w, m)?);
            }
            Ok(V::List(out))
        }

/// `match` (#1143): the pattern's nodes are bound in order, each from the candidates its edge gives (the first from `instances`, a forward edge from the property of the node before it, a backward one from
/// `referencing`); `where` keeps a binding, `return` makes the row (one item: its value; several: a dict by column), then `order by`, `distinct`, `skip`, `limit`. Each candidate costs a step, as an element of a
/// comprehension does; what is read is read through the world, so the reader depends on it as on any read.
fn ev_match(sp: &MatchSpec, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    let mut env2 = Env::child(env);
    for s in &sp.steps { env2.vars.push((s.var.clone(), V::None)); }
    let mut leaves: Vec<MLeaf> = vec![];
    if let Some(e) = m_walk(0, sp, &mut env2, w, m, &mut leaves)? { return Ok(e); }
    let aggregated = sp.items.iter().any(|(_, i)| matches!(i, MItem::Agg(..)));
    // the rows: one per binding, or one per group of the plain items when something is aggregated
    let mut rows: Vec<(Vec<V>, V)> = vec![];   // (order keys, the row)
    let make = |vals: Vec<V>| -> V { if vals.len() == 1 { vals.into_iter().next().unwrap() } else { V::Dict(sp.items.iter().map(|(k, _)| k.clone()).zip(vals).collect()) } };
    let okeys = |vals: &[V], ex: &[V]| -> Vec<V> { let mut e = ex.iter(); sp.order.iter().map(|(o, _)| match o { MOrd::Col(i) => vals[*i].clone(), MOrd::Expr(_) => e.next().cloned().unwrap_or(V::None) }).collect() };
    if !aggregated {
        for l in leaves { let k = okeys(&l.vals, &l.keys); rows.push((k, make(l.vals))); }
    } else {
        let mut groups: Vec<(String, Vec<V>, Vec<Vec<V>>)> = vec![];   // (group text, the plain values, the arguments of each aggregate item per row)
        let mut at: HashMap<String, usize> = HashMap::new();
        let plain_ix: Vec<usize> = sp.items.iter().enumerate().filter(|(_, (_, i))| matches!(i, MItem::Plain(_))).map(|(i, _)| i).collect();
        for l in &leaves {
            let g = format!("{:?}", plain_ix.iter().map(|i| &l.vals[*i]).collect::<Vec<_>>());
            let ix = *at.entry(g.clone()).or_insert_with(|| { groups.push((g, plain_ix.iter().map(|i| l.vals[*i].clone()).collect(), vec![vec![]; sp.items.len()])); groups.len() - 1 });
            for (i, (_, it)) in sp.items.iter().enumerate() { if matches!(it, MItem::Agg(..)) { groups[ix].2[i].push(l.vals[i].clone()); } }
        }
        if groups.is_empty() && plain_ix.is_empty() { groups.push((String::new(), vec![], vec![vec![]; sp.items.len()])); }   // no group, no rows: still the one row of totals
        for (_, plain, args) in groups {
            let mut vals = Vec::with_capacity(sp.items.len());
            let mut pi = plain.into_iter();
            for (i, (_, it)) in sp.items.iter().enumerate() {
                vals.push(match it { MItem::Plain(_) => pi.next().unwrap_or(V::None), MItem::Agg(k, d, arg) => m_aggregate(*k, *d, arg.is_none(), &args[i]) });
            }
            let k = okeys(&vals, &[]);
            rows.push((k, make(vals)));
        }
    }
    if !sp.order.is_empty() {
        rows.sort_by(|a, b| {
            for (i, (_, desc)) in sp.order.iter().enumerate() {
                let o = cmp_total(&a.0[i], &b.0[i]);
                if o != std::cmp::Ordering::Equal { return if *desc { o.reverse() } else { o }; }
            }
            std::cmp::Ordering::Equal
        });
    }
    let mut out: Vec<V> = rows.into_iter().map(|r| r.1).collect();
    if sp.distinct { let mut seen = std::collections::HashSet::new(); out.retain(|v| seen.insert(format!("{v:?}"))); }
    let out: Vec<V> = out.into_iter().skip(sp.skip).take(sp.limit.unwrap_or(usize::MAX)).collect();
    Ok(V::List(out))
}

/// One aggregate over the argument values of a group (a null is not counted, summed or collected; `count(*)` counts every row).
fn m_aggregate(k: AggKind, distinct: bool, star: bool, vals: &[V]) -> V {
    let mut vs: Vec<&V> = if star { vals.iter().collect() } else { vals.iter().filter(|v| !matches!(v, V::None | V::Nil(_))).collect() };
    if distinct { let mut seen = std::collections::HashSet::new(); vs.retain(|v| seen.insert(format!("{v:?}"))); }
    let num = |v: &V| match v { V::Int(n) => Some(*n as f64), V::Float(f) => Some(*f), _ => None };
    match k {
        AggKind::Count => V::Int(vs.len() as i64),
        AggKind::Collect => V::List(vs.into_iter().cloned().collect()),
        AggKind::Sum => { if vs.iter().all(|v| matches!(v, V::Int(_))) { V::Int(vs.iter().map(|v| if let V::Int(n) = v { *n } else { 0 }).sum()) } else { V::Float(vs.iter().filter_map(|v| num(v)).sum()) } }
        AggKind::Avg => { let n: Vec<f64> = vs.iter().filter_map(|v| num(v)).collect(); if n.is_empty() { V::None } else { V::Float(n.iter().sum::<f64>() / n.len() as f64) } }
        AggKind::Min | AggKind::Max => {
            let mut best: Option<&V> = None;
            for v in vs { best = match best { None => Some(v), Some(b) => { let o = py_cmp(v, b); if (k == AggKind::Min && o.map_or(false, |o| o.is_lt())) || (k == AggKind::Max && o.map_or(false, |o| o.is_gt())) { Some(v) } else { Some(b) } } } }
            best.cloned().unwrap_or(V::None)
        }
    }
}

/// One binding that passed `where`: the value of each return item (an aggregate's argument, or nothing for count(*)) and the order keys that are expressions.
struct MLeaf { vals: Vec<V>, keys: Vec<V> }

fn m_candidates(i: usize, sp: &MatchSpec, env: &Env, w: &dyn World) -> Result<Vec<String>, V> {
    let s = &sp.steps[i];
    let label = s.label.as_deref().unwrap_or("Entity");
    let from = |j: usize| -> Option<String> { match env.get(&sp.steps[j].var) { Some(V::Ent(e)) => Some(e.clone()), _ => None } };
    let ids: Vec<String> = match &s.via {
        MVia::Class => match w.host("instances", &[V::Str(label.to_string())]) {
            Some(Ok(V::List(l))) => l.into_iter().filter_map(|v| if let V::Ent(e) = v { Some(e) } else { None }).collect(),
            Some(Ok(e @ V::Error(_))) => return Err(e),
            Some(Err(e)) => return Err(V::err(e)),
            _ => vec![],
        },
        MVia::Fwd(j, prop) => {
            let Some(e) = from(*j) else { return Ok(vec![]) };
            let id = |v: &V| match v { V::Ent(x) | V::Str(x) => Some(x.clone()), _ => None };
            match w.attr(&e, prop) { V::List(l) => l.iter().filter_map(id).collect(), v => id(&v).into_iter().collect() }
        }
        MVia::Back(j, prop) => { let Some(e) = from(*j) else { return Ok(vec![]) }; w.refs(&e, prop) }
    };
    Ok(if matches!(s.via, MVia::Class) { ids } else { ids.into_iter().filter(|e| w.is_class(e, label)).collect() })
}

fn m_walk(i: usize, sp: &MatchSpec, env: &mut Env, w: &dyn World, m: &mut Meter, rows: &mut Vec<MLeaf>) -> Result<Option<V>, Err> {
    if i == sp.steps.len() {
        if let Some(c) = &sp.cond { let cv = ev(c, env, w, m)?; if let V::Error(_) = cv { return Ok(Some(cv)); } if !truthy(&cv) { return Ok(None); } }
        let mut vals = Vec::with_capacity(sp.items.len());
        for (_, it) in &sp.items {
            let v = match it { MItem::Plain(n) | MItem::Agg(_, _, Some(n)) => ev(n, env, w, m)?, MItem::Agg(_, _, None) => V::Bool(true) };
            if let V::Error(_) = v { return Ok(Some(v)); }
            vals.push(v);
        }
        let mut keys = vec![];
        for (o, _) in &sp.order { if let MOrd::Expr(n) = o { keys.push(ev(n, env, w, m)?); } }
        rows.push(MLeaf { vals, keys });
        return Ok(None);
    }
    let cands = match m_candidates(i, sp, env, w) { Ok(c) => c, Err(e) => return Ok(Some(e)) };
    for e in cands {
        m.b.charge(1)?;
        env.vars[i].1 = V::Ent(e);
        if let Some(x) = m_walk(i + 1, sp, env, w, m, rows)? { return Ok(Some(x)); }
    }
    Ok(None)
}

const FOLD_USE: &str = "fold(init, [step for x in xs]): a start value, then a comprehension whose step reads `acc` (the value so far) and `x`";

/// `fold(init, [step for x in xs if keep])` (#1143, operator 2026-11-15): `acc` is `init`; for each x the `if` (it sees `acc` and `x`) may skip it,
/// else `acc` becomes the step's value; the answer is the last `acc`. The comprehension's own shape, so no new syntax: only the name `acc` is new.
/// Every node of `init`, `xs`, the `if` and the step costs its steps as anywhere else (the call itself is one). A null list is empty (as a
/// comprehension's); an Error list, `if` or step is the answer at once.
#[inline(never)]
fn ev_fold(init: &Node, step: &Node, var: &String, iter: &Node, keep: &Option<Box<Node>>, env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    if var == "acc" { return Err("fold: `acc` is the value so far; name the loop's item another way".into()); }
    let mut acc = ev(init, env, w, m)?;
    if let V::Error(_) = acc { return Ok(acc); }
    let xs = match ev(iter, env, w, m)? { V::List(l) => l, V::None | V::Nil(_) => vec![], e @ V::Error(_) => return Ok(e), v => return Err(format!("fold runs over a list, got a {}", kind_word(&v))) };
    let mut env2 = Env::child(env);
    env2.vars.push(("acc".to_string(), V::None));
    env2.vars.push((var.clone(), V::None));
    for x in xs {
        env2.vars[0].1 = std::mem::replace(&mut acc, V::None);
        env2.vars[1].1 = x;
        if let Some(c) = keep {
            let cv = ev(c, &env2, w, m)?;
            if let V::Error(_) = cv { return Ok(cv); }
            if !truthy(&cv) { acc = std::mem::replace(&mut env2.vars[0].1, V::None); continue; }
        }
        acc = ev(step, &env2, w, m)?;
        if let V::Error(_) = acc { return Ok(acc); }
    }
    Ok(acc)
}

#[inline(never)]
/// `ref(<property path>)`: a reference to the property, made without reading it. Only the entity before the last dot is evaluated.
fn ev_ref(args: &[Node], env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    match args {
        [Node::Attr(base, prop)] => match ev(base, env, w, m)? {
            V::Ent(e) => Ok(V::Ref(e, prop.clone())),
            V::Nil(r) => Ok(V::Nil(r)),
            _ => Err(REF_USE.into()),
        },
        _ => Err(REF_USE.into()),
    }
}
/// A reference as it is stored: the entity id, a dot, the property.
pub fn ref_text(eid: &str, prop: &str) -> String { format!("{eid}.{prop}") }
/// A stored reference text -> (entity id, property). The property is what follows the LAST dot and must be a name (letters, digits, `_`; not starting with a digit); the entity is what comes before it and must have the form of an id
/// (`Class:rest`, a foreign `ns::Class:rest` too). A dot or a colon inside the id is fine; nothing is escaped. The reason when it does not split.
pub fn parse_ref(t: &str) -> Result<(String, String), String> {
    let Some((id, prop)) = t.rsplit_once('.') else { return Err(format!("`{t}` is not a reference: no dot (a reference is `Entity:id.prop`)")); };
    if prop.is_empty() { return Err(format!("`{t}` is not a reference: empty property after the last dot")); }
    if prop.chars().next().map_or(false, |c| c.is_ascii_digit()) { return Err(format!("`{t}` is not a reference: the property `{prop}` starts with a digit (an id with a dot is written with its property after the last dot: `Box:1.5.n`)")); }
    if !prop.chars().all(|c| c.is_alphanumeric() || c == '_') { return Err(format!("`{t}` is not a reference: `{prop}` is not a property name (letters, digits and `_`; the property is what follows the last dot)")); }
    if id.is_empty() { return Err(format!("`{t}` is not a reference: no entity before the property")); }
    let tail = id.rsplit_once("::").map_or(id, |(_, r)| r);
    match tail.split_once(':') { Some((c, rest)) if !c.is_empty() && !rest.is_empty() => Ok((id.to_string(), prop.to_string())), _ => Err(format!("`{t}` is not a reference: `{id}` is not an entity id (`Class:rest`)")) }
}
const REF_USE: &str = "ref needs a property path (`ref(this.prop)`, `ref(x.prop)`)";
const TIME_USE: &str = "time takes nothing (now), a reference `ref(this.prop)` (when it last changed), a number (milliseconds from now) or a text: `now`, a duration `-5s` `+10m` `4h` `2d` (s, m, h, d) from now, or an ISO time `2026-12-27T14:30:00` / `2026-12-27 14:30` / `2026-12-27` in the local zone";

/// `time(...)` by the TYPE of its argument: nothing is now (the evaluation's `clock`), a reference is when that property last changed, a number is milliseconds from now (the result is seconds), a text is the small grammar `TIME_USE` lists.
fn ev_time(args: &[Node], env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
    let now = |m: &mut Meter| -> Result<f64, Err> { match ev(&Node::Name("clock".into()), env, w, m)? { V::Int(n) => Ok(n as f64), V::Float(f) => Ok(f), _ => Err("time: the view has no clock".into()) } };
    let a = match args { [] => return ev(&Node::Name("clock".into()), env, w, m), [x] => ev(x, env, w, m)?, _ => return Err(TIME_USE.into()) };
    match a {
        V::Ref(e, p) => Ok(w.changed_at(&e, &p)),
        V::Int(n) => Ok(V::Float(now(m)? + n as f64 / 1000.0)),
        V::Float(f) => Ok(V::Float(now(m)? + f / 1000.0)),
        V::Str(t) => { let n = now(m)?; time_of_text(t.trim(), n).map(V::Float).ok_or_else(|| format!("time: `{t}` is not a time I read: {TIME_USE}")) }
        e @ (V::Nil(_) | V::Error(_)) => Ok(e),
        V::None => Ok(V::None),
        _ => Err(TIME_USE.into()),
    }
}

/// The text grammar of `time(<text>)`: `now`; `[+-]<number><s|m|h|d>` from `now`; an ISO local time `YYYY-MM-DD[T| HH:MM[:SS]]`.
fn time_of_text(t: &str, now: f64) -> Option<f64> {
    if t == "now" { return Some(now); }
    let unit = |c: char| match c { 's' => Some(1.0), 'm' => Some(60.0), 'h' => Some(3600.0), 'd' => Some(86400.0), _ => None };
    if let Some(u) = t.chars().last().and_then(unit) {
        let num = &t[..t.len() - 1];
        let body = num.strip_prefix('+').unwrap_or(num);
        if body.chars().next().map_or(false, |c| c.is_ascii_digit() || c == '-') { if let Ok(x) = body.parse::<f64>() { return Some(now + x * u); } }
    }
    let b = t.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' { return None; }
    let n = |r: std::ops::Range<usize>| t.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit())).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, s) = match b.len() {
        10 => (0, 0, 0),
        16 | 19 if b[10] == b'T' || b[10] == b' ' => (n(11..13)?, if b[13] == b':' { n(14..16)? } else { return None }, if b.len() == 19 { if b[16] == b':' { n(17..19)? } else { return None } } else { 0 }),
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 { return None; }
    Some(crate::clock::from_local(y, mo, d, h, mi, s))
}

fn ev_call(f: &String, args: &[Node], env: &Env, w: &dyn World, m: &mut Meter) -> Result<V, Err> {
            if f == "fold" {
                return match args { [init, Node::Comp(step, var, iter, keep)] => ev_fold(init, step, var, iter, keep, env, w, m), _ => Err(FOLD_USE.into()) };
            }
            if f == "time" { return ev_time(args, env, w, m); }
            if f == "ref" { return ev_ref(args, env, w, m); }
            let a =args.iter().map(|x| ev(x, env, w, m)).collect::<Result<Vec<_>, _>>()?;
            // a call over an Error is that Error (`why` reads it)
            if f != "why" { if let Some(e) = first_error(&a.iter().collect::<Vec<_>>()) { return Ok(e); } }
            let any_null = a.iter().any(nullish);
            let r = call(f, a.clone(), w);
            match r {
                Err(_) if any_null => Ok(null_of(&a.iter().collect::<Vec<_>>(), f).unwrap_or(V::nil(format!("error: {f} of a null")))),   // an error caused by a null is a null
                other => other.map_err(|e| if e.starts_with(f.as_str()) || e.contains("built-ins") { e } else { format!("{}: {}", f, e) }),
            }
        }

// ---- JSON <-> values -----------------------------------------------------------------------------

pub fn from_json(j: &serde_json::Value) -> V {
    use serde_json::Value as J;
    match j {
        J::Null => V::None,
        J::Bool(b) => V::Bool(*b),
        J::Number(n) => if let Some(i) = n.as_i64() { V::Int(i) } else { V::Float(n.as_f64().unwrap_or(f64::NAN)) },
        J::String(s) => V::Str(s.clone()),
        J::Array(a) => V::List(a.iter().map(from_json).collect()),
        // an entity stored by a getter is a reference: {"$ref": "<eid>"} reads back as the entity
        J::Object(o) if o.len() == 1 && o.get("$ref").map(|r| r.is_string()).unwrap_or(false) =>
            V::Ent(o["$ref"].as_str().unwrap_or_default().to_string()),
        J::Object(o) => V::Dict(o.iter().map(|(k, v)| (k.clone(), from_json(v))).collect()),
    }
}

/// A value as JSON. An entity is kept as a reference, `{"$ref": "<eid>"}` (`from_json` reads it back as the entity).
pub fn to_json(v: &V) -> Result<serde_json::Value, Err> {
    use serde_json::Value as J;
    Ok(match v {
        V::None | V::Nil(_) | V::Error(_) => J::Null,
        V::Bool(b) => J::Bool(*b),
        V::Int(i) => J::from(*i),
        V::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).ok_or("not a finite number")?,
        V::Str(s) => J::String(s.clone()),
        V::List(l) => J::Array(l.iter().map(to_json).collect::<Result<_, _>>()?),
        V::Dict(d) => J::Object(d.iter().map(|(k, x)| Ok((k.clone(), to_json(x)?))).collect::<Result<_, Err>>()?),
        V::Ent(e) if reason_class(e).is_some() => J::String(reason_text(e).unwrap_or_default()),   // an engine reason has no row to point at: stored, it is its text
        V::Ref(e, p) => J::String(ref_text(e, p)),   // stored as its text
        V::Ent(e) => J::Object(std::iter::once(("$ref".to_string(), J::String(e.clone()))).collect()),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_builtin_is_reserved() {
        let src = include_str!("expr.rs");
        let a = src.find("fn call(f: &str").unwrap();
        let body = &src[a..];
        for line in body.lines().take(300) {
            let t = line.trim_start();
            if !t.starts_with('"') || !t.contains("=>") { continue; }
            let head = &t[..t.find("=>").unwrap()];
            for name in head.split('|').map(|p| p.trim().trim_matches('"')) {
                if name.chars().all(|c| c.is_alphanumeric() || c == '_') && !name.is_empty() {
                    assert!(super::RESERVED.contains(&name), "builtin {name:?} is missing from RESERVED");
                }
            }
        }
    }

    #[test]
    fn cmp_total_is_a_strict_total_order_across_all_value_kinds() {
        use super::{cmp_total, V};
        use std::cmp::Ordering;
        let samples = vec![
            V::None,
            V::nil("absent"),
            V::Bool(false),
            V::Bool(true),
            V::Int(i64::MIN),
            V::Int(-1),
            V::Int(0),
            V::Float(-0.0),
            V::Float(0.0),
            V::Float(1.5),
            V::Int(1),
            V::Int(9_007_199_254_740_992),
            V::Float(9_007_199_254_740_992.0),
            V::Int(9_007_199_254_740_993),
            V::Int(i64::MAX),
            V::Float(f64::NEG_INFINITY),
            V::Float(f64::INFINITY),
            V::Float(f64::NAN),
            V::Float(-f64::NAN),
            V::Str(String::new()),
            V::Str("a".into()),
            V::Str("b".into()),
            V::Ent("A:1".into()),
            V::Ent("B:2".into()),
            V::List(vec![]),
            V::List(vec![V::None]),
            V::List(vec![V::Int(1), V::Str("x".into())]),
            V::Dict(vec![("b".into(), V::Int(1)), ("a".into(), V::None)]),
            V::Dict(vec![("a".into(), V::None), ("b".into(), V::Int(2))]),
            V::err("alpha"),
            V::err("beta"),
        ];
        for (i, a) in samples.iter().enumerate() {
            assert_eq!(cmp_total(a, a), Ordering::Equal, "reflexivity at {i}");
            for (j, b) in samples.iter().enumerate() {
                let ab = cmp_total(a, b);
                let ba = cmp_total(b, a);
                assert_eq!(ab, ba.reverse(), "antisymmetry at ({i}, {j})");
                for (k, c) in samples.iter().enumerate() {
                    let bc = cmp_total(b, c);
                    let ac = cmp_total(a, c);
                    if ab == Ordering::Less && bc == Ordering::Less {
                        assert_eq!(ac, Ordering::Less, "transitivity < at ({i},{j},{k})");
                    }
                    if ab == Ordering::Equal && bc == Ordering::Equal {
                        assert_eq!(ac, Ordering::Equal, "transitivity == at ({i},{j},{k})");
                    }
                    if ab == Ordering::Equal {
                        assert_eq!(ac, bc, "congruence == at ({i},{j},{k})");
                    }
                }
            }
        }
        // Repeatedly sort permutations to exercise smallsort/driftsort's total-order guard.
        let mut big: Vec<V> = samples.iter().chain(samples.iter().rev()).cloned().collect();
        big.sort_by(cmp_total);
        big.sort_by(|a, b| cmp_total(b, a));
    }
}
