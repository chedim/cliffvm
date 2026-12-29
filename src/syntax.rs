//! Cliffhanger's text form for field setters (#994, the syntax pass). It's membrane's syntax, made consistent:
//!
//! ```text
//! -- a comment
//! Task.status on-setter replan-task:
//!   WHEN this.status == 'done' or this.status == 'failed':
//!     this.goal.replan = 'task ' + this.eid + ' ' + this.status
//!   ELSE WHEN this.status == 'stuck':
//!     this.goal.replan = 'stuck: ' + this.eid
//!   ELSE:
//!     this.note = ''
//! Goal.replan on-setter plan:
//!   ALWAYS: membrane::llm.call = {'about': this.eid, 'prompt': 'plan: ' + this.replan}
//! ```
//!
//! - A setter starts at column 0: `<Class>.<field> on-setter <name>:`. It runs after a write to that field
//!   (the `on` phase).
//! - Its body is indented: `WHEN <expr>:`, then any `ELSE WHEN <expr>:`, then an optional `ELSE:`. The first
//!   true branch runs, and only it. `ALWAYS:` or bare statements under the header mean a branch with no condition.
//! - A statement is `<target>.<field> = <expr>`, on the branch line after the colon or on lines indented under it.
//!   `this` is the entity written. A target other than `this` names another entity by an expression
//!   (`this.goal`). `membrane::llm.call = <expr>` is the LLM call effect.
//! - Expressions are the VM's expression language (`==`, `and`/`or`/`not`, `in`, `x.prop`, `'a' + b`, `{k: v}`).
//! - A bare `name = expr` line (no dotted target) is a LOCAL: visible to the LATER lines of its own block, never stored,
//!   never a property. In a setter it feeds the writes below it (and its FOR loops), per branch. In a getter the lines
//!   under `X.f getter:` are a block: locals, then the last line is the value; each WHEN arm is its own block
//!   (`X.f getter WHEN c:` or `WHEN c:` with its lines indented below). A local may not shadow a property of `this`,
//!   a getter of the class, a builtin, a loop name or an earlier local (the loader refuses it). A local is one line.
//! - An entity name written without quotes is an entity literal, in expressions and on the left of a write: `Goal:board.status = 'x'`,
//!   `membrane::Config:voice:in`. `::` follows a namespace, `:` joins segments, each colon directly followed by a name character
//!   (`WHEN c:` at the end of a line still ends the condition). `[expr]` appends `:<value>` (an integer or text) as the last
//!   segment: `Chat:message[id]`; the path may go on after it (`Chat:message[id]:response`, a child entity; `.response` is a property).
//! - `--` starts a comment outside quotes.
use crate::fields::{Getter, OnSet, LLM_CALL};

type W = (String, String, String);

/// Cut a `--` comment, outside quotes. A backslash inside a quote escapes the next character (`'it\'s'`), as the string lexer reads it: a `\'` does not end the string.
fn strip_comment(line: &str) -> &str {
    let (mut q, mut esc, b) = (None::<char>, false, line.as_bytes());
    for (i, c) in line.char_indices() {
        if esc { esc = false; continue; }
        match q {
            Some(_) if c == '\\' => esc = true,
            Some(o) if c == o => q = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => q = Some(c),
            None if c == '-' && b.get(i + 1) == Some(&b'-') => return &line[..i],
            None => {}
        }
    }
    line
}

/// Byte index of the first character at bracket depth 0, outside quotes, for which `hit` is true.
fn top_level(s: &str, hit: impl Fn(&str, usize) -> bool) -> Option<usize> {
    let (mut q, mut esc, mut depth) = (None::<char>, false, 0i32);
    for (i, c) in s.char_indices() {
        if esc { esc = false; continue; }
        match q {
            Some(o) => { if c == '\\' { esc = true; } else if c == o { q = None; } continue; }
            None if c == '\'' || c == '"' => { q = Some(c); continue; }
            _ => {}
        }
        match c { '(' | '[' | '{' => depth += 1, ')' | ']' | '}' => depth -= 1, _ => {} }
        if depth == 0 && hit(s, i) { return Some(i); }
    }
    None
}

/// A colon inside an unquoted entity name (`Goal:board`, `membrane::Config:x`, `Chat:message[id]:response`): directly between a name
/// character (or a `]`, or the first colon of `::`) and a name character. The end-of-line colon of `WHEN c:` is not one.
fn name_colon(s: &str, i: usize) -> bool {
    let b = s.as_bytes();
    if b[i] != b':' { return false; }
    let nc = |x: Option<&u8>| x.map_or(false, |c| c.is_ascii_alphanumeric() || *c == b'_' || *c >= 0x80);
    let (prev, next) = (if i > 0 { b.get(i - 1) } else { None }, b.get(i + 1));
    (nc(next) && (nc(prev) || prev == Some(&b']') || prev == Some(&b':'))) || (next == Some(&b':') && nc(prev) && nc(b.get(i + 2)))
}

/// The colon that ends a branch's condition: the first one at depth 0 outside quotes that is not inside an entity name.
fn branch_colon(s: &str) -> Option<usize> { top_level(s, |s, i| s.as_bytes()[i] == b':' && !name_colon(s, i)) }

/// The last `.` at bracket depth 0 outside quotes: the property of a write's target (`Goal:g[a.b].status`, `(x.y).status`).
fn last_top_dot(s: &str) -> Option<usize> {
    let (mut q, mut esc, mut depth, mut last) = (None::<char>, false, 0i32, None);
    for (i, c) in s.char_indices() {
        if esc { esc = false; continue; }
        match q {
            Some(o) => { if c == '\\' { esc = true; } else if c == o { q = None; } continue; }
            None if c == '\'' || c == '"' => { q = Some(c); continue; }
            _ => {}
        }
        match c { '(' | '[' | '{' => depth += 1, ')' | ']' | '}' => depth -= 1, '.' if depth == 0 => last = Some(i), _ => {} }
    }
    last
}

/// A write target whose last accessor is an index by ONE quoted literal (`<base>['key']` / `<base>["key"]`): the base and the key -- the same as `<base>.<key> = value` (uniform access). The base may hold brackets/quotes (its own opens are tracked). `base.[expr]` stays the computed-name form; None when the last accessor is not a literal key.
fn last_index_field(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_end();
    if !s.ends_with(']') { return None; }
    let (mut q, mut esc) = (None::<char>, false);
    let mut opens: Vec<usize> = vec![];
    let mut final_open = None;
    for (i, c) in s.char_indices() {
        if esc { esc = false; continue; }
        match q {
            Some(o) => { if c == '\\' { esc = true; } else if c == o { q = None; } continue; }
            None if c == '\'' || c == '"' => { q = Some(c); continue; }
            _ => {}
        }
        match c {
            '(' | '[' | '{' => opens.push(i),
            ')' | ']' | '}' => { let o = opens.pop()?; if i == s.len() - 1 { final_open = Some(o); } }
            _ => {}
        }
    }
    let o = final_open?;
    let base = s[..o].trim_end();
    let key = s[o + 1..s.len() - 1].trim();
    if base.is_empty() { return None; }
    let kb = key.as_bytes();
    if kb.len() < 2 || kb[0] != kb[kb.len() - 1] || (kb[0] != b'\'' && kb[0] != b'"') { return None; }
    let inner = &key[1..key.len() - 1];
    if inner.as_bytes().iter().any(|b| *b == kb[0]) { return None; }
    Some((base, inner))
}

/// The `=` of an assignment: not part of `==`, `!=`, `<=`, `>=`.
fn assign_eq(s: &str) -> Option<usize> {
    top_level(s, |s, i| {
        let b = s.as_bytes();
        b[i] == b'=' && b.get(i + 1) != Some(&b'=') && (i == 0 || !b"=!<>".contains(&b[i - 1]))
    })
}

/// The mark on a write's field for `+=`.
pub const APPEND: &str = "+=";
/// The property a write's field names (without the mark of `+=`).
pub fn written(field: &str) -> &str { field.strip_prefix(APPEND).unwrap_or(field) }

/// The markers of a FOR block in a setter's writes: `(FOR, var, iterable)` ... `(END, "", "")`.
pub const FOR: &str = "FOR";
pub const END: &str = "END";
/// `APPLY <expr>` in a setter's writes: `(APPLY, "", expr)`. The text the expression gives is read as a setter's statements and run right there (fields.rs `run_writes`), with the setter's `this`; nothing is installed.
pub const APPLY: &str = "APPLY";
/// A line `super` in a setter: run the setter this one replaced (same class, property and name in a lower layer) at this place.
pub const SUPER: &str = "SUPER";
/// A local in a setter's writes: `(LET, name, expr)`.
pub const LET: &str = "LET";
/// A constructor in a setter's writes: `(<entity>, CTOR, "Class(name: value, ...)")`, written `<entity> = Class(name: value, ...)`.
/// The entity is the identity of what is made; its text has no `.field`.
pub const CTOR: &str = "(new)";
/// A death in a setter's writes: `(<entity>, KILL, "<expr>")`, written `<entity> = None`: the mirror of a birth. Only a plain `None` destroys (fields.rs `kill`).
pub const KILL: &str = "(gone)";

pub(crate) fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_') && !s.chars().next().unwrap().is_ascii_digit()
}

/// `name = expr` (a bare name, not a dotted target): a local's line.
pub(crate) fn local_line(s: &str) -> Option<(&str, &str)> {
    let eq = assign_eq(s)?;
    let name = s[..eq].trim();
    if is_name(name) { Some((name, s[eq + 1..].trim())) } else { None }
}

/// A getter block's text, each line mapped (a local's value, the last line): `FOR` forms become comprehensions.
fn map_block(expr: &str, at: usize) -> Result<String, String> {
    let mut out: Vec<String> = vec![];
    for line in expr.split('\n') {
        out.push(match local_line(line) { Some((n, v)) => format!("{} = {}", n, for_expr(v, at)?), None => for_expr(line, at)? });
    }
    Ok(out.join("\n"))
}

/// The schedule line a getter or a setter may end with (#1143, operator 2026-12-27): armed for an anchor plus an offset (once), or recurring on a grid. No line, never runs on a clock.
#[derive(Debug, Clone, PartialEq)]
pub enum Sched {
    /// `offset <duration> after <anchor>`: armed for the epoch second the anchor expression gives (per entity) plus `secs`
    After { secs: f64, anchor: String },
    /// `every <duration>`: a grid of `secs` from the start of its first arming
    Every { secs: f64 },
    /// `every <cron string>`: the next second `cron_next` gives, again after each fire
    Cron { text: String },
}

impl Sched {
    /// The line as written (`parse(print(s)) == s`).
    pub fn line(&self) -> String {
        let d = |s: f64| if s.fract() == 0.0 { format!("{}s", s as i64) } else { format!("{s}s") };
        match self { Sched::After { secs, anchor } => format!("offset {} after {}", d(*secs), anchor), Sched::Every { secs } => format!("every {}", d(*secs)), Sched::Cron { text } => format!("every {text}") }
    }
}

/// `<n><unit>`: a whole number and s, m, h or d, in seconds.
fn duration(t: &str) -> Result<f64, String> {
    let t = t.trim();
    let unit = t.chars().last().and_then(|c| match c { 's' => Some(1.0), 'm' => Some(60.0), 'h' => Some(3600.0), 'd' => Some(86400.0), _ => None });
    let n = t.get(..t.len().saturating_sub(1)).filter(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())).and_then(|n| n.parse::<f64>().ok());
    match (n, unit) { (Some(n), Some(u)) => Ok(n * u), _ => Err(format!("`{t}` is not a duration: a whole number and a unit s, m, h or d (`4s`, `10m`, `1h`, `2d`)")) }
}

/// Is this body line a schedule line (`offset <digit>...`, `every <digit>`/`every @`/a cron string), and what does it say? A name `offset` or `every` in an expression is never followed by a number.
/// `setter`: the definition it ends (the reason `before` is refused differs).
fn sched_line(b: &str, setter: bool, at: usize) -> Option<Result<Sched, String>> {
    if let Some(rest) = b.strip_prefix("offset ").map(str::trim_start).filter(|r| r.starts_with(|c: char| c.is_ascii_digit())) {
        return Some((|| {
            let (d, rest) = rest.split_once(char::is_whitespace).ok_or(format!("line {at}: expected `offset <duration> after <anchor>`"))?;
            let secs = duration(d).map_err(|e| format!("line {at}: {e}"))?;
            let rest = rest.trim_start();
            if rest.strip_prefix("before").map_or(false, |a| a.is_empty() || a.starts_with(char::is_whitespace)) {
                return Err(format!("line {at}: {}", if setter { "a setter cannot act in the past" } else { "reading the past is not built yet" }));
            }
            let anchor = rest.strip_prefix("after").filter(|a| a.starts_with(char::is_whitespace)).map(str::trim).filter(|a| !a.is_empty())
                .ok_or(format!("line {at}: expected `offset <duration> after <anchor>`, the anchor is a time expression"))?;
            crate::expr::parse(anchor).map_err(|e| format!("line {at}: the anchor `{anchor}` is not an expression: {e}"))?;
            Ok(Sched::After { secs, anchor: anchor.to_string() })
        })());
    }
    let rest = b.strip_prefix("every ")?.trim();
    let cron = rest.starts_with('@') || (rest.starts_with('*') && rest.split_whitespace().count() >= 5);
    if !cron && !rest.starts_with(|c: char| c.is_ascii_digit()) { return None; }
    // one `<n><unit>` token is the grid; anything else is a cron string (five fields, or `@every <n><unit>`), read by `cron_next`'s own rules
    Some(if cron || rest.split_whitespace().count() > 1 {
        crate::cron::check(rest).map(|_| Sched::Cron { text: rest.to_string() }).map_err(|e| format!("line {at}: `every {rest}`: {e}"))
    } else {
        duration(rest).map_err(|e| format!("line {at}: {e}")).and_then(|secs| if secs > 0.0 { Ok(Sched::Every { secs }) } else { Err(format!("line {at}: `every` needs a duration above 0")) })
    })
}

/// Add a body line to a getter arm: a local before the value, or the value (continued on later lines).
fn add_line(g: &mut Getter, t: &str, at: usize) -> Result<(), String> {
    let value_begun = !g.expr.is_empty() && !g.expr.ends_with('\n');
    if local_line(t).is_some() {
        if value_begun { return Err(format!("line {}: a local goes before the value of getter {}.{}: `{}`", at, g.cls, g.prop, t)); }
        g.expr.push_str(t);
        g.expr.push('\n');
    } else if g.expr.is_empty() || g.expr.ends_with('\n') {
        g.expr.push_str(t);
    } else {
        g.expr = format!("{} {}", g.expr, t);
    }
    Ok(())
}

/// `FOR v IN it: e` is the list `[e for v in it]` (in getters and in a setter's values alike); nested FORs too.
pub fn for_expr(s: &str, at: usize) -> Result<String, String> {
    let t = s.trim();
    let Some(rest) = t.strip_prefix("FOR ") else { return Ok(t.to_string()) };
    let (var, it, body) = for_head(rest, at)?;
    let body = body.ok_or(format!("line {}: `FOR {} IN ...:` needs a value after its `:`", at, var))?;
    Ok(format!("[{} for {} in {}]", for_expr(&body, at)?, var, it))
}

/// `v IN it: rest` -> (v, it, rest or None when nothing follows the `:`).
fn for_head(rest: &str, at: usize) -> Result<(String, String, Option<String>), String> {
    let (var, tail) = rest.split_once(" IN ").ok_or(format!("line {}: expected `FOR <name> IN <list>:`", at))?;
    let var = var.trim();
    if var.is_empty() || !var.chars().all(|c| c.is_alphanumeric() || c == '_') || var.chars().next().map_or(true, |c| c.is_ascii_digit()) {
        return Err(format!("line {}: `FOR {}`: the loop name is one word", at, var));
    }
    let c = branch_colon(tail).ok_or(format!("line {}: `FOR {} IN ...` needs a `:` after its list", at, var))?;
    let (it, body) = (tail[..c].trim(), tail[c + 1..].trim());
    if it.is_empty() { return Err(format!("line {}: `FOR {} IN` has no list", at, var)); }
    Ok((var.to_string(), it.to_string(), if body.is_empty() { None } else { Some(body.to_string()) }))
}

/// A write target written as a bare id with a `-` in it (`Pin:tool-calls`): the `-` is minus, so it names no entity. Quotes, brackets and parentheses (a computed identity) are left alone.
fn dashed_id(tgt: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut seen_colon = false;
    for c in tgt.chars() {
        match quote {
            Some(q) => { if c == q { quote = None; } }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ':' if depth == 0 => seen_colon = true,
                '-' if depth == 0 && seen_colon => return Some(tgt),
                _ => {}
            },
        }
    }
    None
}

/// `name(<one argument>)` as a whole text: the argument, or None (another shape, a second argument, text after the call)
fn one_arg_call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let inner = s.strip_prefix(name)?.strip_prefix('(')?;
    let (mut q, mut esc, mut depth) = (None::<char>, false, 1i32);
    for (i, c) in inner.char_indices() {
        if esc { esc = false; continue; }
        match q { Some(o) => { if c == '\\' { esc = true; } else if c == o { q = None; } continue; } None if c == '\'' || c == '"' => { q = Some(c); continue; } _ => {} }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => { depth -= 1; if depth == 0 { return if i == inner.len() - 1 && !inner[..i].trim().is_empty() { Some(inner[..i].trim()) } else { None }; } }
            ',' if depth == 1 => return None,
            _ => {}
        }
    }
    None
}

fn statement(s: &str, at: usize) -> Result<W, String> {
    if s == "super" { return Ok((SUPER.into(), String::new(), String::new())); }
    if let Some(e) = s.strip_prefix("APPLY ") {
        let e = e.trim();
        if e.is_empty() { return Err(format!("line {}: `APPLY` needs an expression (the text of the statements to run)", at)); }
        return Ok((APPLY.into(), String::new(), e.into()));
    }
    let eq = assign_eq(s).ok_or(format!("line {}: expected `<target>.<field> = <expr>`, got `{}`", at, s))?;
    let (mut lhs, rhs) = (s[..eq].trim(), s[eq + 1..].trim());
    // `<target>.<field> += <expr>` appends to what the property holds: the field carries the mark (`written` takes it off)
    if let Some(l) = lhs.strip_suffix('+') {
        lhs = l.trim_end();
        if is_name(lhs) || lhs == LLM_CALL { return Err(format!("line {}: `+=` appends to a property (`this.{} += ...`), not to a local", at, lhs)); }
        if rhs.is_empty() { return Err(format!("line {}: `{}` has no value", at, lhs)); }
        let (tgt, field, value) = statement(&format!("{lhs} = {rhs}"), at)?;
        if field.is_empty() || field == CTOR || field == KILL || tgt == APPLY { return Err(format!("line {}: `+=` appends to a property: `<target>.<field> += <expr>`", at)); }
        return Ok((tgt, format!("{APPEND}{field}"), value));
    }
    if rhs.is_empty() { return Err(format!("line {}: `{}` has no value", at, lhs)); }
    // `<target> = eval(<text>)` (ONE argument; the two-argument `eval(entity, text)` is the pure getter-side form): the text runs as this setter's statements and the target gets the value of its last line, null when it ends in a statement
    if let Some(inner) = one_arg_call(rhs, "eval") { return Ok((APPLY.into(), lhs.into(), inner.into())); }
    let rhs = for_expr(rhs, at)?;
    let rhs = rhs.as_str();
    if lhs == LLM_CALL { return Ok((LLM_CALL.into(), String::new(), rhs.into())); }
    if is_name(lhs) { return Ok((LET.into(), lhs.into(), rhs.into())); }    // a local
    let Some(d) = last_top_dot(lhs) else {
        // `<base>['key'] = value` is `<base>.key = value` (uniform access); `base.[expr]` stays the computed-name form
        if let Some((tgt, field)) = last_index_field(lhs) {
            return Ok((tgt.into(), field.into(), rhs.into()));
        }
        // `<entity> = Class(name: value, ...)`: a constructor, the entity written is its identity
        if top_level(lhs, name_colon).is_some() || (lhs.starts_with('(') && lhs.ends_with(')')) {   // a computed identity is a parenthesised expression
            match crate::expr::parse_ctor(rhs) {
                Ok(_) => return Ok((lhs.into(), CTOR.into(), rhs.into())),
                // not a constructor: a value, which must be a plain None at run time (a death); a call with unnamed arguments is still the constructor's error
                Err(e) => match crate::expr::parse(rhs) {
                    Ok(n) if !matches!(&n, crate::expr::Node::Call(f, _) if f == crate::expr::MAKE || f.chars().next().map_or(false, |c| c.is_uppercase())) => return Ok((lhs.into(), KILL.into(), rhs.into())),
                    _ => return Err(format!("line {}: `{}`: {}", at, lhs, e)),
                },
            }
        }
        if lhs.starts_with('$') {
            return Err(format!("line {}: `{}` is a read of the entity an id names, not a target: to remove that entity write `(<expr>) = None` (a computed identity is a parenthesised expression), to set a property of it write `{}.<prop> = <value>`", at, lhs, lhs));
        }
        return Err(format!("line {}: `{}` needs a target: write `this.{}`", at, lhs, lhs));
    };
    let (tgt, field) = (&lhs[..d], &lhs[d + 1..]);
    if tgt.is_empty() || field.is_empty() { return Err(format!("line {}: bad target `{}`", at, lhs)); }
    if let Some(id) = dashed_id(tgt) {
        return Err(format!("line {}: the target `{}` has a `-` in an entity id, and a `-` reads as minus; write the id as a text in braces: `${{'{}'}}.{} = ...`", at, tgt, id, field));
    }
    Ok((tgt.into(), field.into(), rhs.into()))
}

/// Parse setters in cliffhanger's text form (getters are skipped: `parse_pack` returns both).
pub fn parse(src: &str) -> Result<Vec<OnSet>, String> { parse_full(src).map(|p| p.setters) }

/// A pack: its header (`PACK <name> <version>`, `IMPORT <name> <major>` lines) and its setters and getters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pack {
    pub name: Option<String>,
    pub version: String,
    pub imports: Vec<(String, u32)>,
    /// `NS <namespace>`: the namespace a peer pack's peer owns (docs/c1f-layers.md, "A peer pack")
    pub ns: Option<String>,
    /// `EXPORT <Class>` header lines: the classes whose entities this pack shows to the peers that import it (docs/c1f-layers.md, "A peer pack")
    pub exports: Vec<String>,
    /// `VIRTUAL <Class>` / `RESIDENT <Class>` header lines: the classes this pack declares RAM-only / always loaded (docs/cliffvm.md, "Storage modes")
    pub virtuals: Vec<String>,
    pub residents: Vec<String>,
    /// `MAPPED <Class> <dtype> [derived]` header lines: the classes this pack declares MAPPED, their `v` kept in the native vector store as that dtype (`f16` only; vecstore.rs);
    /// the second item is the dtype, then ` derived` when what a rule writes to the class stays derived (stored, not journalled)
    pub mapped: Vec<(String, String)>,
    /// `VERB <Class>.<verb>(args)` header lines: the signatures of driver verbs (docs/cliffvm.md in membrane, "Verb signatures")
    pub verbs: Vec<VerbSig>,
    /// `PROP <Class>.<name>: <type>` header lines: the declared types of properties (docs/cliffvm.md in membrane, "Property types")
    pub props: Vec<PropSig>,
    pub setters: Vec<OnSet>,
    pub getters: Vec<Getter>,
}

/// The type of a verb argument: a scalar, a list of a type, or a class (an existing entity of that class, given by its id; `Entity` is any).
#[derive(Debug, Clone, PartialEq)]
pub enum VerbType { Text, Number, Bool, Object, /** any value: a property that holds what an expression gave */ Any, List(Box<VerbType>), Class(String), /** a reference to a property holding the type (`ref of <type>`): the consuming side of `ref(<path>)` */ Ref(Box<VerbType>) }

impl VerbType {
    fn parse(s: &str) -> Result<VerbType, String> {
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("ref of ") { return Ok(VerbType::Ref(Box::new(VerbType::parse(rest)?))); }
        if let Some(rest) = s.strip_prefix("list of ") { return Ok(VerbType::List(Box::new(VerbType::parse(rest)?))); }
        match s {
            "text" => Ok(VerbType::Text), "number" => Ok(VerbType::Number), "bool" => Ok(VerbType::Bool), "object" => Ok(VerbType::Object), "any" => Ok(VerbType::Any),
            c if c.chars().next().map_or(false, |x| x.is_ascii_uppercase()) && c.chars().all(|x| x.is_ascii_alphanumeric() || x == '_') => Ok(VerbType::Class(c.to_string())),
            other => Err(format!("unknown type `{other}` (text, number, bool, object, any, list of <type>, ref of <type>, or a class name)")),
        }
    }
    /// The words of the type as a pack writes it.
    pub fn name(&self) -> String {
        match self { VerbType::Text => "text".into(), VerbType::Number => "number".into(), VerbType::Bool => "bool".into(), VerbType::Object => "object".into(), VerbType::Any => "any".into(), VerbType::List(t) => format!("list of {}", t.name()), VerbType::Ref(t) => format!("ref of {}", t.name()), VerbType::Class(c) => c.clone() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerbArg { pub name: String, pub ty: VerbType, pub required: bool, pub default: Option<serde_json::Value> }

#[derive(Debug, Clone, PartialEq)]
pub struct PropSig { pub cls: String, pub prop: String, pub ty: VerbType }

#[derive(Debug, Clone, PartialEq)]
pub struct VerbSig { pub cls: String, pub verb: String, pub args: Vec<VerbArg>, pub doc: String }

/// `Store.run(sql: text, ...)` (the text after `VERB `).
fn parse_verb(rest: &str, doc: String) -> Result<VerbSig, String> {
    let (head, tail) = rest.split_once('(').ok_or("VERB needs `Class.verb(arguments)`".to_string())?;
    let inner = tail.trim_end().strip_suffix(')').ok_or("VERB needs a closing bracket `)` at the end of the line".to_string())?;
    let (cls, verb) = head.trim().split_once('.').ok_or("VERB needs `Class.verb(arguments)`".to_string())?;
    #[cfg(feature = "store")]   // the browser engine has no drivers: it takes the declaration as it is
    if !crate::drivers::VERBS.iter().any(|(c, v)| *c == cls && *v == verb) { return Err(format!("VERB {cls}.{verb}: there is no driver verb `{cls}.{verb}` (the drivers run: {})", crate::drivers::VERBS.iter().map(|(c, v)| format!("{c}.{v}")).collect::<Vec<_>>().join(", "))); }
    let mut args: Vec<VerbArg> = vec![];
    for part in inner.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, spec) = part.split_once(':').ok_or(format!("VERB {cls}.{verb}: `{part}` needs `name: type`"))?;
        let name = name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(format!("VERB {cls}.{verb}: `{name}` is not an argument name")); }
        if args.iter().any(|a| a.name == name) { return Err(format!("VERB {cls}.{verb}: the argument `{name}` is given twice")); }
        let (ty, default) = match spec.split_once('=') { Some((t, d)) => (t, Some(d.trim())), None => (spec, None) };
        let ty = VerbType::parse(ty).map_err(|e| format!("VERB {cls}.{verb}: argument `{name}`: {e}"))?;
        let default = match default {
            None => None,
            Some("none") => Some(serde_json::Value::Null),
            Some("true") => Some(serde_json::json!(true)),
            Some("false") => Some(serde_json::json!(false)),
            Some(d) if d.len() >= 2 && d.starts_with('\'') && d.ends_with('\'') => Some(serde_json::json!(d[1..d.len() - 1])),
            Some(d) => Some(d.parse::<f64>().map(|n| serde_json::json!(n)).map_err(|_| format!("VERB {cls}.{verb}: argument `{name}`: the default `{d}` is not none, true, false, a number or a 'text'"))?),
        };
        let required = default.is_none();
        if required && args.iter().any(|a| !a.required) { return Err(format!("VERB {cls}.{verb}: the required argument `{name}` is after an optional one: put the required arguments first")); }
        args.push(VerbArg { name: name.to_string(), ty, required, default });
    }
    Ok(VerbSig { cls: cls.to_string(), verb: verb.to_string(), args, doc })
}

impl Pack {
    /// The major version (`2` of `2.1`); a pack without a `PACK` line is version 1.
    pub fn major(&self) -> u32 { self.version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(1) }
    /// The classes this pack declares setters or getters on.
    pub fn classes(&self) -> Vec<String> {
        let mut v: Vec<String> = self.setters.iter().map(|s| s.cls.clone()).chain(self.getters.iter().map(|g| g.cls.clone())).collect();
        v.sort(); v.dedup(); v
    }
}

/// Parse a whole pack: header lines, then setters and getters.
pub fn parse_full(src: &str) -> Result<Pack, String> {
    let mut pack = Pack { version: "1".into(), ..Default::default() };
    let mut body = String::new();
    let mut doc: Vec<String> = vec![];       // the `--` lines directly above a VERB line are its doc
    for (n, raw) in src.lines().enumerate() {
        let line = strip_comment(raw).trim_end();
        if raw.trim_start().starts_with("--") { doc.push(raw.trim_start().trim_start_matches('-').trim().to_string()); body.push_str(raw); body.push('\n'); continue; }
        let was_doc = std::mem::take(&mut doc);
        if let Some(rest) = line.strip_prefix("VERB ") {
            let sig = parse_verb(rest, was_doc.join(" ")).map_err(|e| format!("line {}: {}", n + 1, e))?;
            if pack.verbs.iter().any(|v| v.cls == sig.cls && v.verb == sig.verb) { return Err(format!("line {}: VERB {}.{} is declared twice", n + 1, sig.cls, sig.verb)); }
            pack.verbs.push(sig);
            body.push('\n');
        } else if let Some(rest) = line.strip_prefix("PROP ") {
            let (head, ty) = rest.split_once(':').ok_or(format!("line {}: PROP needs `Class.name: type`", n + 1))?;
            let (cls, prop) = head.trim().split_once('.').ok_or(format!("line {}: PROP needs `Class.name: type`", n + 1))?;
            let ty = VerbType::parse(ty).map_err(|e| format!("line {}: PROP {cls}.{prop}: {e}", n + 1))?;
            if pack.props.iter().any(|p| p.cls == cls && p.prop == prop) { return Err(format!("line {}: PROP {cls}.{prop} is declared twice", n + 1)); }
            pack.props.push(PropSig { cls: cls.into(), prop: prop.into(), ty });
            body.push('\n');
        } else if let Some(rest) = line.strip_prefix("PACK ") {
            let mut it = rest.split_whitespace();
            let name = it.next().ok_or(format!("line {}: PACK needs a name", n + 1))?;
            pack.name = Some(name.to_string());
            if let Some(v) = it.next() {
                if v.split('.').any(|p| p.parse::<u32>().is_err()) { return Err(format!("line {}: a version is numbers and dots: `{}`", n + 1, v)); }
                pack.version = v.to_string();
            }
            body.push('\n');
        } else if let Some(rest) = line.strip_prefix("IMPORT ") {
            let mut it = rest.split_whitespace();
            let name = it.next().ok_or(format!("line {}: IMPORT needs a pack name", n + 1))?;
            let major = match it.next() { Some(m) => m.parse::<u32>().map_err(|_| format!("line {}: IMPORT {} needs a major version number", n + 1, name))?, None => 1 };
            pack.imports.push((name.to_string(), major));
            body.push('\n');
        } else if line == "NS" || line.starts_with("NS ") {
            let mut it = line.split_whitespace().skip(1);
            let ns = it.next().ok_or(format!("line {}: NS needs a namespace (`NS os`)", n + 1))?;
            if it.next().is_some() { return Err(format!("line {}: NS takes one namespace", n + 1)); }
            if !ns.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(format!("line {}: NS {}: a namespace is letters, digits and underscores", n + 1, ns)); }
            if pack.ns.is_some() { return Err(format!("line {}: NS is given once", n + 1)); }
            pack.ns = Some(ns.to_string());
            body.push('\n');
        } else if line == "EXPORT" || line.starts_with("EXPORT ") {
            let mut it = line.split_whitespace().skip(1);
            let class = it.next().ok_or(format!("line {}: EXPORT needs a class name (one class per line: `EXPORT Class`)", n + 1))?;
            if it.next().is_some() { return Err(format!("line {}: EXPORT takes one class per line: `EXPORT {}`, then another line for the next class", n + 1, class)); }
            if !class.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(format!("line {}: EXPORT {}: a class name is letters, digits and underscores", n + 1, class)); }
            reserved_class(class, n + 1, false)?;
            if !pack.exports.iter().any(|c| c == class) { pack.exports.push(class.to_string()); }
            body.push('\n');
        } else if line == "VIRTUAL" || line.starts_with("VIRTUAL ") || line == "RESIDENT" || line.starts_with("RESIDENT ") {
            // a STORAGE MODE of a class (docs/cliffvm.md, "Storage modes"): one class per line, declared by the pack that owns the class
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let mut it = rest.split_whitespace();
            let class = it.next().ok_or(format!("line {}: {} needs a class name (one class per line: `{} Request`)", n + 1, word, word))?;
            if it.next().is_some() { return Err(format!("line {}: {} takes one class per line: `{} {}`, then another line for the next class", n + 1, word, word, class)); }
            if !class.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(format!("line {}: {} {}: a class name is letters, digits and underscores", n + 1, word, class)); }
            reserved_class(class, n + 1, false)?;
            let mine = if word == "VIRTUAL" { &mut pack.virtuals } else { &mut pack.residents };
            if !mine.iter().any(|c| c == class) { mine.push(class.to_string()); }
            body.push('\n');
        } else if line == "MAPPED" || line.starts_with("MAPPED ") {
            // a MAPPED class (docs/cliffvm.md, "Storage modes"): `MAPPED <Class> <dtype>`, its `v` kept in the native vector store; only f16 so far
            let mut it = line.split_whitespace().skip(1);
            let class = it.next().ok_or(format!("line {}: MAPPED needs a class name and a dtype (`MAPPED Vector f16`)", n + 1))?;
            let dtype = it.next().ok_or(format!("line {}: MAPPED {} needs a dtype (`MAPPED {} f16`: the only dtype so far)", n + 1, class, class))?;
            // an optional third word `derived`: what a rule writes to the class stays a DERIVED write (stored, restored at a restart, never journalled); without it a rule's writes are journalled whole
            let derived = match it.next() { None => false, Some(w) if w == crate::vecstore::DERIVED => true, Some(w) => return Err(format!("line {}: MAPPED {} {} {}: the only word after the dtype is `derived` (a rule's writes are stored, not journalled)", n + 1, class, dtype, w)) };
            if it.next().is_some() { return Err(format!("line {}: MAPPED takes one class, one dtype and at most `derived`: `MAPPED {} {}`", n + 1, class, dtype)); }
            if !class.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(format!("line {}: MAPPED {}: a class name is letters, digits and underscores", n + 1, class)); }
            if dtype != crate::vecstore::DTYPE { return Err(format!("line {}: MAPPED {} {}: the dtype `{}` is not supported (only `{}`)", n + 1, class, dtype, dtype, crate::vecstore::DTYPE)); }
            reserved_class(class, n + 1, false)?;
            let mode = if derived { format!("{dtype} {}", crate::vecstore::DERIVED) } else { dtype.to_string() };
            if !pack.mapped.iter().any(|(c, _)| c == class) { pack.mapped.push((class.to_string(), mode)); }
            body.push('\n');
        } else {
            body.push_str(raw);
            body.push('\n');
        }
    }
    if let Some((c, _)) = pack.mapped.iter().find(|(c, _)| pack.virtuals.contains(c) || pack.residents.contains(c)) {
        return Err(format!("{c} is declared MAPPED and also VIRTUAL or RESIDENT: a class has one storage mode (leave the other line out)"));
    }
    if let Some(c) = pack.virtuals.iter().find(|c| pack.residents.contains(c)) {
        return Err(format!("{c} is declared both VIRTUAL and RESIDENT: a class has one storage mode (VIRTUAL = kept in memory only, RESIDENT = stored and always loaded; leave both out for stored and loaded on demand)"));
    }
    let (setters, getters) = parse_pack_as(&body, pack.name.as_deref() == Some(ROOT_PACK))?;
    pack.setters = setters;
    pack.getters = getters;
    Ok(pack)
}

/// The root pack (membrane/packs/entity.c1f): the one pack that may declare the class `Error` (#1143).
pub const ROOT_PACK: &str = "entity";

/// `Error` is the kind of a failure (`x is Error`) and the class a failed entity carries, owned by the root pack: no other pack may declare the name (#1143).
fn reserved_class(cls: &str, at: usize, root: bool) -> Result<(), String> {
    if !root && cls.eq_ignore_ascii_case("Error") { Err(format!("line {at}: `Error` is reserved as the kind of a failure (`x is Error`): a class may not be called Error")) } else { Ok(()) }
}

/// Parse a pack: its setters and its getters (`<Class>.<field> getter: <expr>`, the expression on the header line
/// or on indented lines under it). Errors name the line and say what was expected.
pub fn parse_pack(src: &str) -> Result<(Vec<OnSet>, Vec<Getter>), String> { parse_pack_as(src, false) }

/// `parse_pack`, for the root pack when `root` (it may declare the class `Error`).
/// The lines of a text as statements read them: a line whose brackets are still open continues on the next lines (a list, a dict or a call may span lines, as in any expression). Each is
/// (the number of its first physical line, its text with the comment cut).
fn logical_lines(src: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = vec![];
    let (mut cur, mut start, mut depth) = (String::new(), 0usize, 0i32);
    for (n, raw) in src.lines().enumerate() {
        let line = strip_comment(raw).trim_end().to_string();
        if depth <= 0 { cur = line.clone(); start = n + 1; } else { cur.push(' '); cur.push_str(line.trim()); }
        let mut q = None::<char>;
        let mut it = line.chars();
        while let Some(c) = it.next() {
            match q {
                Some(o) => { if c == '\\' { it.next(); } else if c == o { q = None; } }   // inside a text a backslash escapes the next character
                None => match c { '\'' | '"' => q = Some(c), '(' | '[' | '{' => depth += 1, ')' | ']' | '}' => depth -= 1, _ => {} },
            }
        }
        if depth <= 0 { depth = 0; out.push((start, std::mem::take(&mut cur))); }
    }
    if !cur.is_empty() { out.push((start, cur)); }
    out
}
fn parse_pack_as(src: &str, root: bool) -> Result<(Vec<OnSet>, Vec<Getter>), String> { parse_pack_in(src, root, true) }
/// `strict` = a pack's text: a setter that writes nothing is its author's mistake. A BLOCK (`eval`'s text, `parse_block`) may write nothing: its value is its result.
/// The comment of a definition (#1143): the contiguous whole-line `--` comments directly above the header line `at` (1-based), without the `--` and one space, joined by newlines.
/// A blank line (or any other line) between the comment and the header detaches it; none = "".
fn doc_above(raw: &[&str], at: usize) -> String {
    let mut lines: Vec<&str> = vec![];
    let mut i = at.saturating_sub(1);
    while i > 0 {
        let t = raw[i - 1].trim();
        let Some(c) = t.strip_prefix("--") else { break };
        lines.push(c.strip_prefix(' ').unwrap_or(c));
        i -= 1;
    }
    lines.reverse();
    lines.join("\n")
}
fn parse_pack_in(src: &str, root: bool, strict: bool) -> Result<(Vec<OnSet>, Vec<Getter>), String> {
    let raw: Vec<&str> = src.lines().collect();
    let mut getters: Vec<Getter> = vec![];
    // each getter definition's arm: its WHEN condition (None: the default) and the line it starts on
    let mut arms: Vec<(Option<String>, usize)> = vec![];
    let mut in_getter = false;
    let mut out: Vec<OnSet> = vec![];
    // the branches of the setter being read: (condition, writes); `None` before its first line
    let mut branches: Vec<(String, Vec<W>)> = vec![];
    let mut state = 0u8; // 0: before any branch; 1: in WHEN/ELSE WHEN; 2: after ELSE or ALWAYS (no more branches)
    // the open FOR blocks of the setter being read: each FOR line's indent (a line indented no deeper ends it)
    let mut fors: Vec<usize> = vec![];
    fn end_fors(fors: &mut Vec<usize>, branches: &mut [(String, Vec<W>)], upto: Option<usize>) {
        while let Some(&d) = fors.last() {
            if upto.map_or(false, |i| i > d) { break; }
            fors.pop();
            if let Some(b) = branches.last_mut() { b.1.push((END.into(), String::new(), String::new())); }
        }
    }
    // a getter in block form (`X.f getter:` then WHEN / ELSE WHEN / ELSE lines): 0 none yet, 1 after WHEN, 2 after ELSE
    let mut gstate = 0u8;
    let mut sched_closed = false;   // the schedule line of the definition being read was seen: it ends the definition
    let mut arm_indent = 0usize;       // the indent of the block-form arm line being read: deeper lines are its block
    fn close(out: &mut Vec<OnSet>, branches: &mut Vec<(String, Vec<W>)>) -> Result<(), String> {
        let Some(last) = out.last_mut() else { return Ok(()) };
        if branches.is_empty() { return Err(format!("setter {} has no body", last.name)); }
        let mut it = std::mem::take(branches).into_iter();
        let (when, writes) = it.next().unwrap();
        last.when = when; last.writes = writes; last.els = it.collect();
        Ok(())
    }
    for (at, text) in logical_lines(src) {
        let line = text.as_str();
        if line.trim().is_empty() { continue; }
        if !line.starts_with(char::is_whitespace) {
            // `<Class>.<field> getter: <expr>`, or an arm: `<Class>.<field> getter WHEN <cond>: <expr>`
            let head = line.split_once(" getter:").map(|(p, e)| (p, None, e)).or_else(|| {
                line.split_once(" getter WHEN").map(|(p, rest)| match branch_colon(rest) {
                    Some(c) => (p, Some(rest[..c].trim()), &rest[c + 1..]),
                    None => (p, Some(""), ""),
                })
            });
            if let Some((path, when, expr)) = head {
                end_fors(&mut fors, &mut branches, None);
                if !in_getter { close(&mut out, &mut branches)?; }
                if let Some(g) = getters.last() { if g.expr.trim().is_empty() { return Err(format!("getter {}.{} has no expression", g.cls, g.prop)); } }
                // `X.f lazy getter:` and `X.f lazy cached getter:`
                let (path, lazy, cached) = match path.trim_end().strip_suffix(" cached") {
                    Some(q) => match q.trim_end().strip_suffix(" lazy") { Some(r) => (r, true, true), None => return Err(format!("line {}: `cached` goes with `lazy`: `<Class>.<field> lazy cached getter:` (an eager getter is always cached)", at)) },
                    None => match path.trim_end().strip_suffix(" lazy") { Some(r) => (r, true, false), None => (path, false, false) },
                };
                let (cls, prop) = path.trim().split_once('.').ok_or(format!("line {}: expected `<Class>.<field> getter:`", at))?;
                reserved_class(cls, at, root)?;
                if when == Some("") { return Err(format!("line {}: the getter arm `WHEN` has no condition (or no `:` after it)", at)); }
                getters.push(Getter { cls: cls.into(), prop: prop.into(), expr: expr.trim().into(), arms: 1, lazy, cached, doc: doc_above(&raw, at), ..Default::default() });
                arms.push((when.map(|w| w.to_string()), at));
                in_getter = true;
                gstate = 0;
                sched_closed = false;
                continue;
            }
            end_fors(&mut fors, &mut branches, None);
            if in_getter { in_getter = false; } else { close(&mut out, &mut branches)?; }
            let head = line.strip_suffix(':').ok_or(format!("line {}: a setter header ends with `:`", at))?;
            // `on-write`: a setter of writes only, over a getter (the getter's own values are not writes, and it is computed again after the run)
            // `on-append`: the same, of `+=`: it is handed only what is added
            // `on-load`: an `on-setter` that also runs once for the first value its getter takes after the entity is loaded
            let (path, name, on_write, on_append, on_load) = head.split_once(" on-setter ").map(|(p, n)| (p, n, false, false, false))
                .or_else(|| head.split_once(" on-write ").map(|(p, n)| (p, n, true, false, false)))
                .or_else(|| head.split_once(" on-append ").map(|(p, n)| (p, n, false, true, false)))
                .or_else(|| head.split_once(" on-load ").map(|(p, n)| (p, n, false, false, true)))
                .ok_or(format!("line {}: expected `<Class>.<field> on-setter <name>:` or `<Class>.<field> on-write <name>:`", at))?;
            let (cls, prop) = path.trim().split_once('.').ok_or(format!("line {}: expected `<Class>.<field>`", at))?;
            reserved_class(cls, at, root)?;
            // `Class.prop[name] on-write n:`: the handler of a write of one key; `name` is what it calls the key
            let (prop, key) = match prop.strip_suffix(']').and_then(|p| p.split_once('[')) {
                Some((p, k)) if on_write && is_name(k.trim()) => (p, k.trim()),
                Some(_) => return Err(format!("line {}: `<Class>.<prop>[<name>]` is a header of `on-write` only, and `<name>` is a name", at)),
                None => (prop, ""),
            };
            let name = name.trim();
            if name.is_empty() || name.contains(char::is_whitespace) { return Err(format!("line {}: the setter needs a one-word name", at)); }
            out.push(OnSet { name: name.into(), cls: cls.into(), prop: prop.into(), on_write, on_append, on_load, key: key.into(), doc: doc_above(&raw, at), ..Default::default() });
            state = 0;
            sched_closed = false;
            continue;
        }
        if in_getter {
            // the block form, as a setter's: WHEN c: e / ELSE WHEN c: e / ELSE: e under `X.f getter:` (e may be the lines below)
            let b = line.trim();
            if let Some(sl) = sched_line(b, false, at) {
                if sched_closed { return Err(format!("line {}: a definition has one schedule line", at)); }
                getters.last_mut().unwrap().sched = Some(sl?);
                sched_closed = true;
                continue;
            }
            if sched_closed { return Err(format!("line {}: the schedule line ends the definition: nothing follows it", at)); }
            let indent = line.len() - line.trim_start().len();
            let kw = if b.starts_with("ELSE WHEN ") { Some("ELSE WHEN") } else if b.starts_with("WHEN ") { Some("WHEN") }
                else if b.starts_with("ELSE:") { Some("ELSE") } else { None };
            if let Some(k) = kw {
                let (cls, prop) = { let g = getters.last().unwrap(); (g.cls.clone(), g.prop.clone()) };
                let rest = &b[k.len()..];
                let (when, e) = if k == "ELSE" { (None, rest[1..].trim().to_string()) } else {
                    let c = branch_colon(rest).ok_or(format!("line {}: `{}` needs a `:` after its condition", at, k))?;
                    let cond = rest[..c].trim();
                    if cond.is_empty() { return Err(format!("line {}: `{}` has no condition", at, k)); }
                    (Some(cond.to_string()), rest[c + 1..].trim().to_string())
                };
                arm_indent = indent;
                match (k, gstate) {
                    ("WHEN", 0) => {
                        let g = getters.last_mut().unwrap();
                        if !g.expr.trim().is_empty() { return Err(format!("line {}: getter {}.{} has a value on its header line: write its arms under an empty `getter:`", at, cls, prop)); }
                        g.expr = e; *arms.last_mut().unwrap() = (when, at); gstate = 1;
                    }
                    ("WHEN", _) => return Err(format!("line {}: a second WHEN in one getter: use ELSE WHEN", at)),
                    (_, 1) => { let lz = getters.last().map_or(false, |g| g.lazy); let ca = getters.last().map_or(false, |g| g.cached); getters.push(Getter { cls, prop, expr: e, arms: 1, lazy: lz, cached: ca, ..Default::default() }); arms.push((when, at)); if k == "ELSE" { gstate = 2; } }
                    _ => return Err(format!("line {}: {} must follow a WHEN", at, k)),
                }
                continue;
            }
            if gstate != 0 && indent <= arm_indent { return Err(format!("line {}: after a getter's WHEN, only ELSE WHEN / ELSE lines (or the arm's own lines, indented under it)", at)); }
            let g = getters.last_mut().unwrap();            // a getter's body: locals, then the value (continued on indented lines)
            add_line(g, b, at)?;
            continue;
        }
        if out.is_empty() { return Err(format!("line {}: indented line before any setter header", at)); }
        let body = line.trim();
        if let Some(sl) = sched_line(body, true, at) {
            if sched_closed { return Err(format!("line {}: a definition has one schedule line", at)); }
            out.last_mut().unwrap().sched = Some(sl?);
            sched_closed = true;
            continue;
        }
        if sched_closed { return Err(format!("line {}: the schedule line ends the definition: nothing follows it", at)); }
        let indent = line.len() - line.trim_start().len();
        end_fors(&mut fors, &mut branches, Some(indent));
        if let Some(rest) = body.strip_prefix("FOR ") {           // a FOR block: its writes run once per item
            let (var, it, inline) = for_head(rest, at)?;
            if state == 0 { branches.push(("True".into(), vec![])); state = 2; }
            let b = branches.last_mut().unwrap();
            b.1.push((FOR.into(), var, it));
            match inline {
                Some(st) => { b.1.push(statement(&st, at)?); b.1.push((END.into(), String::new(), String::new())); }
                None => fors.push(indent),
            }
            continue;
        }
        let (kw, rest): (Option<&str>, &str) = if let Some(r) = body.strip_prefix("ELSE WHEN ") { (Some("ELSE WHEN"), r) }
            else if let Some(r) = body.strip_prefix("WHEN ") { (Some("WHEN"), r) }
            else if let Some(r) = body.strip_prefix("ELSE:") { (Some("ELSE"), r) }
            else if let Some(r) = body.strip_prefix("ALWAYS:") { (Some("ALWAYS"), r) }
            else { (None, body) };
        match kw {
            Some(k @ ("WHEN" | "ELSE WHEN")) => {
                if k == "WHEN" && state != 0 { return Err(format!("line {}: a second WHEN in one setter: use ELSE WHEN, or a new setter", at)); }
                if k == "ELSE WHEN" && state != 1 { return Err(format!("line {}: ELSE WHEN must follow a WHEN", at)); }
                let c = branch_colon(rest).ok_or(format!("line {}: `{}` needs a `:` after its condition", at, k))?;
                let (cond, tail) = (rest[..c].trim(), rest[c + 1..].trim());
                if cond.is_empty() { return Err(format!("line {}: `{}` has no condition", at, k)); }
                branches.push((cond.into(), vec![]));
                if !tail.is_empty() { branches.last_mut().unwrap().1.push(statement(tail, at)?); }
                state = 1;
            }
            Some(k) => { // ELSE or ALWAYS
                if k == "ELSE" && state != 1 { return Err(format!("line {}: ELSE must follow a WHEN", at)); }
                if k == "ALWAYS" && state != 0 { return Err(format!("line {}: ALWAYS is a setter's only branch", at)); }
                branches.push(("True".into(), vec![]));
                let tail = rest.trim();
                if !tail.is_empty() { branches.last_mut().unwrap().1.push(statement(tail, at)?); }
                state = 2;
            }
            None => {
                if state == 0 { branches.push(("True".into(), vec![])); state = 2; }   // bare statements: ALWAYS
                branches.last_mut().unwrap().1.push(statement(body, at)?);
            }
        }
    }
    end_fors(&mut fors, &mut branches, None);
    if !in_getter { close(&mut out, &mut branches)?; }
    for s in &out {
        for ws in std::iter::once(&s.writes).chain(s.els.iter().map(|(_, w)| w)) {
            for (i, (t, v, _)) in ws.iter().enumerate() {
                if strict && t == FOR && ws.get(i + 1).map_or(true, |n| n.0 == END) {
                    return Err(format!("setter {}: `FOR {} IN ...:` has no writes under it", s.name, v));
                }
            }
        }
    }
    let real = |w: &Vec<W>| w.iter().any(|x| x.0 != FOR && x.0 != END && x.0 != LET);
    if let Some(s) = out.iter().find(|s| strict && !real(&s.writes) && s.els.iter().all(|(_, w)| !real(w))) {
        return Err(format!("setter {} writes nothing", s.name));
    }
    if let Some(g) = getters.iter().find(|g| g.expr.trim().is_empty()) { return Err(format!("getter {}.{} has no expression", g.cls, g.prop)); }
    if let Some(g) = getters.iter().find(|g| g.expr.ends_with('\n')) { return Err(format!("getter {}.{}: a block ends with its value: its last line is a local", g.cls, g.prop)); }
    if let Some(bad) = ['\u{1}', '\r'].iter().find(|c| src.contains(**c)) { return Err(format!("a pack's text holds no control character {:?}", bad)); }
    for g in getters.iter_mut() { g.expr = map_block(&g.expr, 0).map_err(|e| format!("getter {}.{}: {}", g.cls, g.prop, e))?; }
    for g in &getters { crate::expr::parse_block(&g.expr).map_err(|e| format!("getter {}.{}: {}", g.cls, g.prop, e))?; }
    for (g, (when, at)) in getters.iter().zip(&arms) {          // each arm's condition
        if let Some(c) = when { crate::expr::parse(c).map_err(|e| format!("line {}: getter {}.{} WHEN: {}", at, g.cls, g.prop, e))?; }
    }
    check_locals(&out, &getters)?;
    let folded = fold_arms(getters, arms)?;
    for g in &folded { crate::expr::parse_block(&g.expr).map_err(|e| format!("getter {}.{}: {}", g.cls, g.prop, e))?; }
    Ok((out, folded))
}

/// A field's getter arms, in written order, as one getter: `(e1) if (c1) else ((e2) if (c2) else default)`; no default
/// arm: None. A default must be the last arm, and there is one at most.
fn fold_arms(getters: Vec<Getter>, arms: Vec<(Option<String>, usize)>) -> Result<Vec<Getter>, String> {
    let mut order: Vec<(String, String)> = vec![];
    let mut lazy_keys: std::collections::HashSet<(String, String)> = Default::default();   // `X.f lazy getter:` on any arm makes the getter lazy
    let mut cached_keys: std::collections::HashSet<(String, String)> = Default::default();   // and `lazy cached` on any arm makes it cached
    let mut scheds: std::collections::HashMap<(String, String), Sched> = Default::default();   // the schedule line, one per getter however many arms it has
    let mut by: std::collections::HashMap<(String, String), Vec<(Option<String>, usize, String)>> = Default::default();
    let mut docs: std::collections::HashMap<(String, String), String> = Default::default();   // the comment of the first arm that has one
    for (g, (when, at)) in getters.into_iter().zip(arms) {
        let k = (g.cls.clone(), g.prop.clone());
        if g.lazy { lazy_keys.insert(k.clone()); }
        if g.cached { cached_keys.insert(k.clone()); }
        if !g.doc.is_empty() { docs.entry(k.clone()).or_insert(g.doc.clone()); }
        if let Some(sc) = &g.sched { if scheds.insert(k.clone(), sc.clone()).is_some() { return Err(format!("line {}: getter {}.{} has more than one schedule line: a definition has one schedule line", at, g.cls, g.prop)); } }
        if !by.contains_key(&k) { order.push(k.clone()); }
        let v = by.entry(k).or_default();
        if let Some((None, first, _)) = v.iter().find(|a| a.0.is_none()) {
            return Err(if when.is_none() {
                format!("line {}: getter {}.{} has two defaults (lines {} and {}): give one a WHEN", at, g.cls, g.prop, first, at)
            } else {
                format!("line {}: a getter arm of {}.{} after its default (line {}) never runs: put the default last", at, g.cls, g.prop, first)
            });
        }
        v.push((when, at, g.expr));
    }
    Ok(order.into_iter().map(|k| {
        let v = by.remove(&k).unwrap();
        let parts: Vec<(Option<String>, String)> = v.iter().map(|(w, _, e)| (w.clone(), e.clone())).collect();
        let lazy = lazy_keys.contains(&k);
        let cached = cached_keys.contains(&k);
        let doc = docs.remove(&k).unwrap_or_default();
        let sched = scheds.remove(&k);
        Getter { cls: k.0, prop: k.1, expr: fold_parts(&parts), arms: v.len(), parts, lazy, cached, doc, sched, ..Default::default() }
    }).collect())
}

/// Getter arms as one expression: `(e1) if (c1) else ((e2) if (c2) else default)`; no default arm: None. (A default ends the list.)
pub fn fold_parts(v: &[(Option<String>, String)]) -> String {
    if v.len() == 1 && v[0].0.is_none() { return v[0].1.clone(); }
    v.iter().rev().fold(String::from("None"), |rest, (when, e)| match when {
        Some(c) => format!("({}) if ({}) else ({})", e, c, rest),
        None => e.clone(),
    })
}

fn print_writes(out: &mut String, ws: &[W], indent: &str) {
    let mut ind = indent.to_string();
    for (t, p, v) in ws {
        if t == FOR { out.push_str(&format!("{}FOR {} IN {}:\n", ind, p, v)); ind.push_str("  "); }
        else if t == END { ind.truncate(ind.len().saturating_sub(2)); }
        else if t == LET { out.push_str(&format!("{}{} = {}\n", ind, p, v)); }
        else if t == APPLY { out.push_str(&format!("{}APPLY {}\n", ind, v)); }
        else if t == SUPER { out.push_str(&format!("{}super\n", ind)); }
        else if t == LLM_CALL { out.push_str(&format!("{}{} = {}\n", ind, LLM_CALL, v)); }
        else if p == CTOR || p == KILL { out.push_str(&format!("{}{} = {}\n", ind, t, v)); }
        else { out.push_str(&format!("{}{}.{} {}= {}\n", ind, t, written(p), if p.starts_with(APPEND) { "+" } else { "" }, v)); }
    }
}

/// Print setters in the text form (`parse(print(s)) == s`). Used to migrate translated scripts.
pub fn print(sets: &[OnSet]) -> String {
    let mut out = String::new();
    for s in sets {
        for l in s.doc.lines() { out.push_str(&format!("-- {}\n", l)); }
        out.push_str(&format!("{}.{}{} {} {}:\n", s.cls, s.prop, if s.key.is_empty() { String::new() } else { format!("[{}]", s.key) }, if s.on_write { "on-write" } else if s.on_append { "on-append" } else if s.on_load { "on-load" } else { "on-setter" }, s.name));
        if s.when == "True" && s.els.is_empty() {
            out.push_str("  ALWAYS:\n");
        } else {
            out.push_str(&format!("  WHEN {}:\n", s.when));
        }
        print_writes(&mut out, &s.writes, "    ");
        for (c, ws) in &s.els {
            if c == "True" { out.push_str("  ELSE:\n"); } else { out.push_str(&format!("  ELSE WHEN {}:\n", c)); }
            print_writes(&mut out, ws, "    ");
        }
        if let Some(sc) = &s.sched { out.push_str(&format!("  {}\n", sc.line())); }
    }
    out
}

/// Names a local may not take: the builtins, the engine's names, pronouns, keywords.
fn reserved(name: &str) -> Option<&'static str> {
    if crate::expr::RESERVED.contains(&name) { Some("builtin or reserved name") } else { None }
}

/// The names read or written as `this.<name>` in a text.
fn this_names(text: &str, out: &mut std::collections::BTreeSet<String>) {
    for pre in ["this."] {
        for (i, _) in text.match_indices(pre) {
            if i > 0 && { let c = text.as_bytes()[i - 1]; c.is_ascii_alphanumeric() || c == b'_' || c == b'.' } { continue; }
            let name: String = text[i + pre.len()..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !name.is_empty() { out.insert(name); }
        }
    }
}

/// A local may not shadow a property of `this`, a getter of the class, a builtin or an earlier local; none twice in a block.
/// "Properties of this" are the names the class's own text reads or writes as `this.<name>` (and its setters' triggers).
fn check_locals(setters: &[OnSet], getters: &[Getter]) -> Result<(), String> {
    let mut props: std::collections::HashMap<String, std::collections::BTreeSet<String>> = Default::default();
    for g in getters { let e = props.entry(g.cls.clone()).or_default(); e.insert(g.prop.clone()); this_names(&g.expr, e); }
    for st in setters {
        let e = props.entry(st.cls.clone()).or_default();
        e.insert(st.prop.clone());
        this_names(&st.when, e);
        for (c, ws) in std::iter::once((&st.when, &st.writes)).chain(st.els.iter().map(|(c, w)| (c, w))) {
            this_names(c, e);
            for (t, f, v) in ws { this_names(v, e); if t == "this" || t == "x" { e.insert(f.clone()); } else if t != FOR && t != END && t != LET && t != APPLY { this_names(t, e); } }
        }
    }
    let none = std::collections::BTreeSet::new();
    let refuse = |what: &str, name: &str, why: String| -> Result<(), String> { Err(format!("{}: the local `{}` would shadow {}", what, name, why)) };
    let check = |what: &str, cls: &str, name: &str, earlier: &[String]| -> Result<(), String> {
        if earlier.iter().any(|e| e == name) { return Err(format!("{}: the local `{}` is defined twice in a block (it would shadow the earlier one)", what, name)); }
        if let Some(r) = reserved(name) { return refuse(what, name, format!("a {}", r)); }
        let p = props.get(cls).unwrap_or(&none);
        if getters.iter().any(|g| g.cls == cls && g.prop == name) { return refuse(what, name, format!("the getter {}.{}", cls, name)); }
        if p.contains(name) { return refuse(what, name, format!("the property `this.{}` of {}", name, cls)); }
        Ok(())
    };
    for g in getters {
        let mut seen: Vec<String> = vec![];
        let lines: Vec<&str> = g.expr.split('\n').collect();
        for line in &lines[..lines.len().saturating_sub(1)] {
            if let Some((n, _)) = local_line(line) { check(&format!("getter {}.{}", g.cls, g.prop), &g.cls, n, &seen)?; seen.push(n.to_string()); }
        }
    }
    for st in setters {
        for ws in std::iter::once(&st.writes).chain(st.els.iter().map(|(_, w)| w)) {
            let mut scopes: Vec<Vec<String>> = vec![vec![]];
            for (t, n, _) in ws {
                let seen: Vec<String> = scopes.iter().flatten().cloned().collect();
                let what = format!("{}.{} on-setter {}", st.cls, st.prop, st.name);
                if t == FOR { scopes.push(vec![]); scopes.last_mut().unwrap().push(n.clone()); }
                else if t == END { if scopes.len() > 1 { scopes.pop(); } }
                else if t == LET { check(&what, &st.cls, n, &seen)?; scopes.last_mut().unwrap().push(n.clone()); }
            }
        }
    }
    Ok(())
}

/// The statements of a text, as a setter body would hold them (`ALWAYS:` and the lines): `APPLY` runs these. A text that does not parse is an Err with the line.
/// A text for `<target> = eval(<text>)`: its statements, and the text of its last line when that is a bare expression (the value). A text with no value, or empty, has none.
pub fn parse_block_value(text: &str) -> Result<(Vec<W>, Option<String>), String> {
    if text.trim().is_empty() { return Ok((vec![], None)); }
    if let Ok(w) = parse_block(text) { return Ok((w, None)); }
    let ls: Vec<&str> = text.lines().collect();
    for k in (0..ls.len()).rev() {
        let tail = ls[k..].join("\n");
        if crate::expr::parse(tail.trim()).is_err() { continue; }
        let head = ls[..k].join("\n");
        let w = if head.trim().is_empty() { vec![] } else { match parse_block(&head) { Ok(w) => w, Err(_) => continue } };
        return Ok((w, Some(tail)));
    }
    // nothing fit: when the rest is fine, say what is wrong with the last line
    if let Some(last) = ls.last() {
        let head = ls[..ls.len() - 1].join("\n");
        if head.trim().is_empty() || parse_block(&head).is_ok() {
            if let Err(e) = crate::expr::parse(last.trim()) { return Err(format!("the last line is not a write, a local or a value: {}", e)); }
        }
    }
    parse_block(text).map(|w| (w, None))
}
/// `<lhs> = <rhs>` as one statement
pub fn assignment(lhs: &str, rhs: &str) -> Result<W, String> { statement(&format!("{} = {}", lhs, rhs), 0) }

pub fn parse_block(text: &str) -> Result<Vec<W>, String> {
    let body: String = text.lines().map(|l| format!("    {}\n", l)).collect();
    let src = format!("Block.go on-setter apply:\n  ALWAYS:\n{}", body);
    let (setters, _) = parse_pack_in(&src, false, false).map_err(|e| e.replace("line ", "block line ").to_string())?;
    let st = setters.into_iter().next().ok_or("the block has no statements")?;
    if !st.els.is_empty() { return Err("the block has more than one branch".into()); }
    Ok(st.writes)
}

/// A declared verb as a JSON-schema tool signature (what a model is offered): the arguments by type, and the `why` and `context` every model tool carries (the write check lets them through).
pub fn verb_schema(v: &VerbSig) -> crate::expr::V {
    use crate::expr::V;
    let ty = |t: &VerbType| match t { VerbType::Text => "string", VerbType::Number => "number", VerbType::Bool => "boolean", VerbType::Object => "object", VerbType::Any => "any", VerbType::List(_) => "array", VerbType::Class(_) | VerbType::Ref(_) => "string" };
    let say = |a: &VerbArg| match (&a.ty, &a.default) {
        (VerbType::Class(c), _) => format!("an existing {c}: its id"),
        (t, Some(d)) if !d.is_null() => format!("{}, default {d}", t.name()),
        (t, _) => t.name(),
    };
    let one = |t: &str, d: String| V::Dict(vec![("type".into(), V::Str(t.into())), ("description".into(), V::Str(d))]);
    let mut props: Vec<(String, V)> = v.args.iter().map(|a| (a.name.clone(), one(ty(&a.ty), say(a)))).collect();
    props.push(("why".into(), one("string", "why you call it".into())));
    props.push(("context".into(), one("string", "what comes of it, for the entity you go back to".into())));
    let mut req: Vec<V> = v.args.iter().filter(|a| a.required).map(|a| V::Str(a.name.clone())).collect();
    req.push(V::Str("why".into()));
    V::Dict(vec![("type".into(), V::Str("object".into())), ("properties".into(), V::Dict(props)), ("required".into(), V::List(req))])
}
