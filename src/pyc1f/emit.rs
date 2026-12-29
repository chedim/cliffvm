//! Python -> c1f (docs/python-c1f.md): the syntax tree of the model's text becomes the pack text the engine loads, with the Python line of every c1f line.
//! What the engine has no form for is refused here with its reason and the rewrite; a refusal does not stop the walk, so one run reports them all.
use super::lex::diag;
use super::parse::{Class, Def, FP, K, E, Module, SK, St};
use super::{words, Diag, Options};

type Line = (String, usize);

pub const PY_KEYWORDS: [&str; 35] = ["False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield"];

/// a name as the c1f has it: a Python keyword written with a trailing `_` (`from_`) is the keyword
pub fn c1f_name(n: &str) -> String {
    if let Some(b) = n.strip_suffix('_') { if is_kw_us(b) { return b.to_string(); } }
    n.to_string()
}
/// a Python keyword (the lowercase ones) followed by any number of `_`
pub fn is_kw_us(s: &str) -> bool { let b = s.trim_end_matches('_'); PY_KEYWORDS.contains(&b) && b.chars().next().map_or(false, |c| c.is_lowercase()) }
/// a name as Python has it: a keyword takes a trailing `_`
pub fn py_name(n: &str) -> String { if is_kw_us(n) { format!("{n}_") } else { n.to_string() } }
/// a setter's name as c1f has it: `_` is `-`, `__` is `_`
pub fn setter_name(py: &str) -> String { c1f_name(py).replace("__", "\u{0}").replace('_', "-").replace('\u{0}', "_") }

fn name_char(c: char) -> bool { c.is_alphanumeric() || c == '_' }
/// is this text an entity literal as c1f writes it unquoted (`Goal:board`, `membrane::Chat:main`, `Chat:message:5`)?
pub fn is_entity_literal(s: &str) -> bool {
    let mut it = s.char_indices().peekable();
    let first_end = loop { match it.peek() { Some((_, c)) if name_char(*c) => { it.next(); } Some((i, _)) => break *i, None => break s.len() } };
    let first = &s[..first_end];
    if first.is_empty() || first.chars().next().map_or(true, |c| !(c.is_alphabetic() || c == '_')) { return false; }
    if ["and", "or", "not", "in", "is", "if", "else", "lambda", "for", "await", "yield", "True", "False", "None"].contains(&first) { return false; }
    let mut rest = &s[first_end..];
    if rest.is_empty() { return false; }
    let mut single = false;
    if let Some(r) = rest.strip_prefix("::") { let n = r.chars().take_while(|c| name_char(*c)).count(); if n == 0 { return false; } rest = &r[r.char_indices().nth(n).map_or(r.len(), |x| x.0)..]; }
    else if !rest.starts_with(':') { return false; }
    while !rest.is_empty() {
        let Some(r) = rest.strip_prefix(':') else { return false };
        if r.starts_with(':') { return false; }
        let n = r.chars().take_while(|c| name_char(*c)).count();
        if n == 0 { return false; }
        single = true;
        rest = &r[r.char_indices().nth(n).map_or(r.len(), |x| x.0)..];
    }
    let _ = single;
    true
}

/// an id with a property written after it: `membrane::Chat:main.unanswered` is the id `membrane::Chat:main` and the property `unanswered` (c1f reads the same text so: an id is followed by `.<name>`); a tail that is not a name (`Box:1.5`) is no property
pub fn id_with_property(s: &str) -> Option<(&str, &str)> {
    let (id, prop) = s.rsplit_once('.')?;
    let ok = prop.chars().next().map_or(false, |c| c.is_alphabetic() || c == '_') && prop.chars().all(name_char);
    (ok && is_entity_literal(id)).then_some((id, prop))
}

pub fn c1f_str(s: &str) -> String {
    let mut o = String::from("'");
    for c in s.chars() { match c { '\\' => o.push_str("\\\\"), '\'' => o.push_str("\\'"), '\n' => o.push_str("\\n"), '\r' => o.push_str("\\r"), '\t' => o.push_str("\\t"), '\0' => o.push_str("\\0"), c => o.push(c) } }
    o.push('\'');
    o
}

/// the functions of the engine a model may call by name
pub fn is_engine_fn(f: &str) -> bool {
    crate::expr::RESERVED.contains(&f) && f.chars().next().map_or(false, |c| c.is_lowercase())
        && !["this", "x", "clock", "it", "that", "they", "them", "these", "those", "he", "him", "she", "her", "and", "or", "not", "in", "is", "if", "else", "lambda", "for", "await", "yield"].contains(&f)
}
fn engine_fns() -> Vec<&'static str> { crate::expr::RESERVED.iter().copied().filter(|f| is_engine_fn(f)).collect() }

const KINDS: [&str; 8] = ["Int", "Float", "Num", "Text", "Bool", "List", "Dict", "Error"];

struct Cx { subst: Option<(String, String)>, bound: Vec<String>, depth: usize }

/// `known`: the properties of the classes the model's class extends, as the host lists them (None: `self.<name>` is not checked); `own`: the names the class being read defines;
/// `ids`: its properties whose getter returns one id text (`'membrane::Chat:main'`), which is a text and no entity
pub struct Em<'a> { pub src: &'a str, pub diags: Vec<Diag>, pub out: Vec<Line>, pub m: &'a Module, pub functions: &'a [String], pub known: Option<&'a [String]>, pub exists: Option<&'a dyn Fn(&str) -> bool>, pub class_exists: Option<&'a dyn Fn(&str) -> bool>, pub own: Vec<String>, pub ids: Vec<String>, pub used: Vec<String> }

type X = Option<(String, u8)>;   // the c1f text and its precedence: 0 conditional, 1 or, 2 and, 3 not, 4 comparison, 5 + -, 6 * /, 7 unary minus, 8 atom

fn wrap(x: (String, u8), min: u8) -> String { if x.1 < min { format!("({})", x.0) } else { x.0 } }

impl<'a> Em<'a> {
    fn refuse(&mut self, s: usize, e: usize, why: String) { let d = diag(self.src, s, e, why); self.diags.push(d); }
    fn line_of(&self, at: usize) -> usize { super::lex::line_col(self.src, at).0 }
    fn push(&mut self, t: String, py: usize) { self.out.push((t, py)); }
    fn text_of(&self, e: &E) -> String { self.src[e.s.min(self.src.len())..e.e.min(self.src.len())].to_string() }

    // ---- expressions -------------------------------------------------------------------------------------------------------------

    fn name(&self, n: &str, cx: &Cx) -> String {
        if n == "self" { return "this".into(); }
        if let Some((p, prop)) = &cx.subst { if n == p && !cx.bound.iter().any(|b| b == n) { return format!("this.{prop}"); } }
        c1f_name(n)
    }

    /// `self.<n>` is a name the class, its bases or the VM define; a READ `self.<x>.<n>` of a property of an id text is refused (a write to it is the c1f form `(this.x).n = v`: the target is the entity the text names)
    fn self_name_ok(&mut self, e: &E, b: &E, n: &str, read: bool) -> bool {
        match &b.k {
            K::Name(s) if s == "self" => {
                self.used.push(n.to_string());
                let Some(known) = self.known else { return true };
                let c = c1f_name(n);
                if self.own.iter().chain(known.iter()).any(|k| k == n || *k == c) || crate::vm::vm_provided(&c).is_some() { return true; }
                let names: Vec<&str> = self.own.iter().chain(known.iter()).map(String::as_str).collect();
                let near = words::near_names(n, &names);
                self.refuse(e.s, e.e, words::unknown_property(n, &near));
                false
            }
            K::Attr(i, x) if read && matches!(&i.k, K::Name(s) if s == "self") && self.ids.iter().any(|y| y == x) => { self.refuse(b.s, b.e, words::text_entity(x, n)); false }
            _ => true,
        }
    }

    /// a bare name is a local the code assigns, a parameter (the one written value of a setter), a loop or comprehension variable, a class name, or a name of the engine (`acc`, the value so far inside `fold`); checked when the host lists the known names (the same switch as `self.<name>`)
    fn bare_name_ok(&mut self, e: &E, n: &str, cx: &Cx) -> bool {
        let Some(known) = self.known else { return true };
        let is_param = cx.subst.as_ref().map_or(false, |(p, _)| p == n);
        if n == "self" || n == "acc" || is_param || cx.bound.iter().any(|b| b == n) || n.chars().next().map_or(true, |c| !c.is_lowercase())
            || crate::expr::RESERVED.contains(&n) || self.functions.iter().any(|f| f == n) { return true; }
        let props: Vec<&str> = self.own.iter().chain(known.iter()).map(String::as_str).collect();
        let near: Vec<String> = words::near_names(n, &props).into_iter().map(|x| format!("self.{x}")).collect();
        self.refuse(e.s, e.e, words::unknown_name(n, &near));
        false
    }

    fn ex(&mut self, e: &E, cx: &mut Cx) -> X {
        match &e.k {
            K::Bad => None,
            K::Int(v) => Some((v.to_string(), 8)),
            K::Float(v) => Some((format!("{v:?}"), 8)),
            K::Str(s) => Some((c1f_str(s), 8)),
            K::FStr(parts) => {
                let mut pieces: Vec<String> = vec![];
                for p in parts { match p { FP::Lit(l) => pieces.push(c1f_str(l)), FP::Hole(h) => { let x = self.ex(h, cx)?; pieces.push(format!("str({})", x.0)); } } }
                if pieces.is_empty() { return Some(("''".into(), 8)); }
                let one = pieces.len() == 1;
                Some((pieces.join(" + "), if one { 8 } else { 5 }))
            }
            K::Name(n) => { if !self.bare_name_ok(e, n, cx) { return None; } Some((self.name(n, cx), 8)) }
            K::List(v) | K::Tuple(v) => {
                let mut o = vec![];
                for x in v { o.push(self.ex(x, cx)?.0); }
                Some((format!("[{}]", o.join(", ")), 8))
            }
            K::Dict(items) => {
                let mut o = vec![];
                let mut ok = true;
                for (k, v) in items {
                    let kt = match &k.k { K::Str(s) => Some(c1f_str(s)), _ => { self.refuse(k.s, k.e, words::dict_key()); None } };
                    let vt = self.ex(v, cx);
                    match (kt, vt) { (Some(a), Some(b)) => o.push(format!("{a}: {}", b.0)), _ => ok = false }
                }
                if ok { Some((format!("{{{}}}", o.join(", ")), 8)) } else { None }
            }
            K::Attr(b, n) => {
                if !self.self_name_ok(e, b, n, true) { return None; }
                let bx = self.ex(b, cx)?;
                Some((format!("{}.{}", wrap(bx, 8), c1f_name(n)), 8))
            }
            K::Index(b, i) => {
                if let K::Slice(lo, hi) = &i.k {
                    let bx = self.ex(b, cx);
                    return match (lo, hi) {
                        (None, Some(h)) => { let h = self.ex(h, cx); let bx = bx?; Some((format!("head({}, {})", bx.0, h?.0), 8)) }
                        (Some(l), None) if matches!(l.k, K::Neg(_)) => { let inner = match &l.k { K::Neg(n) => n.as_ref(), _ => unreachable!() }; let n = self.ex(inner, cx); let bx = bx?; Some((format!("tail({}, {})", bx.0, n?.0), 8)) }
                        _ => { self.refuse(e.s, e.e, words::slice()); None }
                    };
                }
                let bx = self.ex(b, cx);
                let ix = self.ex(i, cx);
                let (bx, ix) = (bx?, ix?);
                // an entity literal followed by [ is a keyed literal: its read by id is the form that indexes
                let bt = if bx.0.contains(':') && is_entity_literal(&bx.0) { format!("${{{}}}", c1f_str(&bx.0)) } else { wrap(bx, 8) };
                Some((format!("{bt}[{}]", ix.0), 8))
            }
            K::Slice(..) => { self.refuse(e.s, e.e, words::slice()); None }
            K::Call(f, args, kw) => self.call(e, f, args, kw, cx),
            K::Bin(op, a, b) => {
                let (pa, pb) = (self.ex(a, cx), self.ex(b, cx));
                let (pa, pb) = (pa?, pb?);
                let (p, la, lb) = if *op == "+" || *op == "-" { (5, 5, 6) } else { (6, 6, 7) };
                Some((format!("{} {} {}", wrap(pa, la), op, wrap(pb, lb)), p))
            }
            K::Neg(a) => { let x = self.ex(a, cx)?; let t = wrap(x, 7); Some((if t.starts_with('-') { format!("-({t})") } else { format!("-{t}") }, 7)) }
            K::Not(a) => { let x = self.ex(a, cx)?; Some((format!("not {}", wrap(x, 3)), 3)) }
            K::And(v) | K::Or(v) => {
                let and = matches!(e.k, K::And(_));
                let (p, child) = if and { (2u8, 3u8) } else { (1u8, 2u8) };
                let mut o = vec![];
                let mut ok = true;
                for x in v { match self.ex(x, cx) { Some(t) => o.push(wrap(t, child)), None => ok = false } }
                if ok { Some((o.join(if and { " and " } else { " or " }), p)) } else { None }
            }
            K::Cmp(a, ops) => {
                let at = self.ex(a, cx);
                let mut text = wrap(at?, 5);
                for (op, r) in ops {
                    let is_op = *op == "is" || *op == "is not";
                    let none = matches!(&r.k, K::Name(n) if n == "None");
                    let boolean = matches!(&r.k, K::Name(n) if n == "True" || n == "False");
                    if is_op && (none || boolean) { text.push_str(if *op == "is" { " == " } else { " != " }); text.push_str(&self.text_of(r)); continue; }
                    if is_op {
                        let names: Option<Vec<String>> = match &r.k { K::Name(n) => Some(vec![n.clone()]), K::Tuple(v) => v.iter().map(|x| match &x.k { K::Name(n) => Some(n.clone()), _ => None }).collect(), _ => None };
                        match names { Some(ns) => { text.push_str(&format!(" {op} ")); text.push_str(&if ns.len() == 1 { ns[0].clone() } else { format!("({})", ns.join(", ")) }); continue; } None => { self.refuse(r.s, r.e, "is takes a kind or a class name: x is Error, x is (A, B). Compare values with ==.".into()); return None; } }
                    }
                    let rt = self.ex(r, cx);
                    text.push_str(&format!(" {op} "));
                    text.push_str(&wrap(rt?, 5));
                }
                Some((text, 4))
            }
            K::IfExp(a, c, b) => {
                let (ta, tc, tb) = (self.ex(a, cx), self.ex(c, cx), self.ex(b, cx));
                Some((format!("{} if {} else {}", wrap(ta?, 1), wrap(tc?, 1), tb?.0), 0))
            }
            K::Comp(elt, var, it, cond) => {
                cx.bound.push(var.clone());
                let te = self.ex(elt, cx);
                let ti = self.ex(it, cx);
                let tc = match cond { Some(c) => Some(self.ex(c, cx)), None => None };
                cx.bound.pop();
                let (te, ti) = (te?, ti?);
                let v = c1f_name(var);
                Some((match tc { Some(c) => format!("[{} for {} in {} if {}]", te.0, v, wrap(ti, 1), wrap(c?, 1)), None => format!("[{} for {} in {}]", te.0, v, wrap(ti, 1)) }, 8))
            }
        }
    }

    /// the id and the property of a text written as `<id>.<name>`, when the host says the whole text is no entity and the id is one (no host answer: nothing is said)
    fn split_id(&self, s: &str) -> Option<(String, String)> {
        let exists = self.exists?;
        let (id, prop) = id_with_property(s)?;
        (!exists(s) && exists(id)).then(|| (id.to_string(), prop.to_string()))
    }

    /// the entity an id names: `Goal:board` when the id is a literal, `${expr}` otherwise
    fn entity_ref(&mut self, e: &E, args: &[E], kw: &[(String, E)], cx: &mut Cx) -> X {
        if args.len() == 2 && kw.is_empty() {
            let split = match &args[0].k { K::Str(s) => self.split_id(s), _ => None };
            let at = match (&split, &args[0].k) { (Some((i, _)), _) => Some(i.clone()), (None, K::Str(s)) if is_entity_literal(s) => Some(s.clone()), _ => None };
            self.refuse(e.s, e.e, words::entity_assign(at.as_deref(), split.as_ref().map(|(_, p)| p.as_str())));
            return None;
        }
        if args.len() != 1 || !kw.is_empty() { self.refuse(e.s, e.e, words::arity("entity", "one id: entity('Class:key')")); return None; }
        let a = &args[0];
        if let K::Str(s) = &a.k { if let Some((id, prop)) = self.split_id(s) { self.refuse(e.s, e.e, words::property_in_id(&id, &prop)); return None; } }
        if let K::Str(s) = &a.k { if !self.id_text_ok(e, s) { return None; } }
        match &a.k {
            K::Str(s) if is_entity_literal(s) => Some((s.clone(), 8)),
            K::FStr(parts) => {
                if let Some(t) = self.keyed(parts, cx) { return Some((t, 8)); }
                let x = self.ex(a, cx)?;
                Some((format!("${{{}}}", x.0), 8))
            }
            _ => { let x = self.ex(a, cx)?; Some((format!("${{{}}}", x.0), 8)) }
        }
    }

    /// `f'Chat:message:{id}:response'` as `Chat:message[id]:response`, when the pieces have that shape
    fn keyed(&mut self, parts: &[FP], cx: &mut Cx) -> Option<String> {
        let mut out = String::new();
        let mut prev_hole = false;
        let mut any = false;
        for (i, p) in parts.iter().enumerate() {
            match p {
                FP::Lit(l) => {
                    let next_hole = matches!(parts.get(i + 1), Some(FP::Hole(_)));
                    let mut t = l.as_str();
                    if next_hole { t = t.strip_suffix(':')?; }
                    if prev_hole { if !t.is_empty() && !t.starts_with(':') { return None; } out.push_str(t); }
                    else if i == 0 { if t.is_empty() { return None; } out.push_str(t); }
                    else { return None; }
                    prev_hole = false;
                }
                FP::Hole(h) => {
                    if i == 0 { return None; }
                    let before = diag_len(self);
                    let x = self.ex(h, cx);
                    let x = match x { Some(x) => x, None => { self.diags.truncate(before); return None; } };
                    out.push_str(&format!("[{}]", x.0));
                    prev_hole = true;
                    any = true;
                }
            }
        }
        if !any { return None; }
        // the literal part before the first key must be a valid start of an entity literal
        let head: String = out.chars().take_while(|c| *c != '[').collect();
        if !is_entity_literal(&head) { return None; }
        Some(out)
    }

    fn call(&mut self, e: &E, f: &E, args: &[E], kw: &[(String, E)], cx: &mut Cx) -> X {
        match &f.k {
            K::Name(n) => {
                match n.as_str() {
                    "entity" => return self.entity_ref(e, args, kw, cx),
                    "c1f" => {
                        return match (args.first().map(|a| &a.k), args.len(), kw.is_empty()) {
                            (Some(K::Str(s)), 1, true) => Some((s.clone(), 0)),
                            _ => { self.refuse(e.s, e.e, words::arity("c1f", "one text: c1f('<expression>')")); None }
                        };
                    }
                    "isinstance" => {
                        if args.len() != 2 || !kw.is_empty() { self.refuse(e.s, e.e, words::arity("isinstance", "an object and a kind")); return None; }
                        let x = self.ex(&args[0], cx)?;
                        let kinds: Option<Vec<String>> = match &args[1].k { K::Name(k) => Some(vec![k.clone()]), K::Tuple(v) => v.iter().map(|x| match &x.k { K::Name(k) => Some(k.clone()), _ => None }).collect(), _ => None };
                        let Some(ks) = kinds else { self.refuse(args[1].s, args[1].e, "isinstance takes a kind or a class name: isinstance(x, Error).".into()); return None };
                        return Some((format!("{} is {}", wrap(x, 5), if ks.len() == 1 { ks[0].clone() } else { format!("({})", ks.join(", ")) }), 4));
                    }
                    "delete" | "apply" | "llm_call" | "super" | "pack" | "requires" => { self.refuse(e.s, e.e, words::constructor_in_expression().replace("a constructor is a statement: Case(<id>, name=value).", &format!("{n}(...) is a statement of its own line."))); return None; }
                    _ => {}
                }
                let is_class = n.chars().next().map_or(false, |c| c.is_uppercase()) && !KINDS.contains(&n.as_str()) && n != "None";
                if is_class { self.refuse(e.s, e.e, words::constructor_in_expression()); return None; }
                if let Some(w) = words::py_builtin(n) { self.refuse(e.s, e.e, w); return None; }
                if !is_engine_fn(n) && !KINDS.contains(&n.as_str()) && n != "None" && !self.functions.iter().any(|f| f == n) {
                    let near = words::near(n, &engine_fns());
                    self.refuse(e.s, e.e, if near.is_empty() { format!("no function {n}.") } else { format!("no function {n}. Did you mean {}?", near.join(", ")) });
                    return None;
                }
                if !kw.is_empty() { self.refuse(e.s, e.e, words::kwargs()); return None; }
                let mut o = vec![];
                let mut ok = true;
                for a in args { match self.ex(a, cx) { Some(t) => o.push(t.0), None => ok = false } }
                if ok { Some((format!("{}({})", n, o.join(", ")), 8)) } else { None }
            }
            K::Attr(obj, m) => self.method(e, obj, m, args, kw, cx),
            _ => { self.refuse(e.s, e.e, "only a function is called: f(x).".into()); None }
        }
    }

    fn method(&mut self, e: &E, obj: &E, m: &str, args: &[E], kw: &[(String, E)], cx: &mut Cx) -> X {
        // Django-shaped reads: `Class.objects.all()`, `.filter(a=1)`, `.get('k')`, `Class.get('k')`
        let class_of = |o: &E| -> Option<String> { match &o.k { K::Name(c) if c.chars().next().map_or(false, |x| x.is_uppercase()) => Some(c.clone()), _ => None } };
        if let K::Attr(inner, objects) = &obj.k {
            if objects == "objects" { if let Some(c) = class_of(inner) {
                match m {
                    "all" if args.is_empty() && kw.is_empty() => return Some((format!("instances({})", c1f_str(&c)), 8)),
                    "filter" if args.is_empty() => {
                        if kw.is_empty() { return Some((format!("instances({})", c1f_str(&c)), 8)); }
                        let v = if cx.depth == 0 { "_e".to_string() } else { format!("_e{}", cx.depth) };
                        cx.depth += 1;
                        let mut conds = vec![];
                        for (k, val) in kw { let t = self.ex(val, cx); if let Some(t) = t { conds.push(format!("{v}.{} == {}", c1f_name(k), wrap(t, 5))); } }
                        cx.depth -= 1;
                        if conds.len() != kw.len() { return None; }
                        return Some((format!("[{v} for {v} in instances({}) if {}]", c1f_str(&c), conds.join(" and ")), 8));
                    }
                    "get" if args.len() == 1 && kw.is_empty() => return self.class_get(&c, &args[0], cx),
                    _ => {}
                }
            } }
        }
        if m == "get" && args.len() == 1 && kw.is_empty() { if let Some(c) = class_of(obj) { return self.class_get(&c, &args[0], cx); } }
        let mutating = ["append", "extend", "insert", "pop", "remove", "clear", "update", "sort", "reverse", "add", "discard", "setdefault", "popitem", "appendleft"];
        if mutating.contains(&m) { self.refuse(e.s, e.e, words::mutation()); return None; }
        if m == "format" { self.refuse(e.s, e.e, words::format_()); return None; }
        let simple = ["lower", "strip", "startswith", "endswith", "replace", "keys"];
        if !kw.is_empty() { self.refuse(e.s, e.e, words::kwargs()); return None; }
        let ob = self.ex(obj, cx);
        let mut av = vec![];
        let mut ok = ob.is_some();
        for a in args { match self.ex(a, cx) { Some(t) => av.push(t.0), None => ok = false } }
        if !ok { return None; }
        let ob = ob.unwrap();
        let o = ob.0;
        let want = |n: usize, p: &mut Self| -> bool { if av.len() == n { true } else { p.refuse(e.s, e.e, words::arity(m, &format!("{n} argument(s)"))); false } };
        match m {
            _ if simple.contains(&m) => {
                let n = match m { "lower" | "strip" | "keys" => 0, "replace" => 2, _ => 1 };
                if !want(n, self) { return None; }
                let mut all = vec![o]; all.extend(av);
                Some((format!("{m}({})", all.join(", ")), 8))
            }
            "split" if av.is_empty() => Some((format!("words({o})"), 8)),
            "splitlines" if av.is_empty() => Some((format!("lines({o})"), 8)),
            "join" => { if !want(1, self) { return None; } Some((format!("join({}, {o})", av[0]), 8)) }
            "get" => { if !want(1, self) { return None; } Some((format!("{}[{}]", wrap((o, ob.1), 8), av[0]), 8)) }
            _ => { self.refuse(e.s, e.e, words::method(m)); None }
        }
    }

    fn class_get(&mut self, c: &str, a: &E, cx: &mut Cx) -> X {
        match &a.k {
            K::Str(s) if is_entity_literal(&format!("{c}:{s}")) => Some((format!("{c}:{s}"), 8)),
            _ => { let x = self.ex(a, cx)?; Some((format!("${{{} + {}}}", c1f_str(&format!("{c}:")), wrap(x, 6)), 8)) }
        }
    }

    // ---- the pack ---------------------------------------------------------------------------------------------------------------------

    fn doc_above(&self, line: usize) -> Vec<String> {
        let mut v = vec![];
        let mut at = line.saturating_sub(1);
        while at > 0 { match self.m.comments.iter().find(|c| c.0 == at) { Some(c) => { v.push(c.1.clone()); at -= 1; } None => break } }
        v.reverse();
        v
    }

    pub fn module(&mut self, opt: &Options) {
        let mut header: Vec<Line> = vec![];
        let mut own_pack = false;
        // module-level directives first: they are the header
        let mut rest: Vec<&St> = vec![];
        for st in &self.m.body {
            match &st.k {
                SK::Expr(E { k: K::Call(f, args, kw), .. }) if matches!(&f.k, K::Name(n) if ["pack", "requires", "namespace", "export", "resident", "virtual", "mapped", "verb"].contains(&n.as_str())) => {
                    let name = match &f.k { K::Name(n) => n.clone(), _ => unreachable!() };
                    let texts: Option<Vec<String>> = args.iter().map(|a| match &a.k { K::Str(s) => Some(s.clone()), K::Int(i) => Some(i.to_string()), _ => None }).collect();
                    let line = self.line_of(st.s);
                    let Some(t) = texts.filter(|_| kw.is_empty()) else { self.refuse(st.s, st.e, words::directive(&name)); continue };
                    let l = match (name.as_str(), t.len()) {
                        ("pack", 1) => { own_pack = true; format!("PACK {}", t[0]) }
                        ("pack", 2) => { own_pack = true; format!("PACK {} {}", t[0], t[1]) }
                        ("requires", 1) => format!("IMPORT {}", t[0]),
                        ("requires", 2) => format!("IMPORT {} {}", t[0], t[1]),
                        ("namespace", 1) => format!("NS {}", t[0]),
                        ("export", n) if n >= 1 => t.iter().map(|c| format!("EXPORT {c}")).collect::<Vec<_>>().join("\n"),
                        ("resident", n) if n >= 1 => t.iter().map(|c| format!("RESIDENT {c}")).collect::<Vec<_>>().join("\n"),
                        ("virtual", n) if n >= 1 => t.iter().map(|c| format!("VIRTUAL {c}")).collect::<Vec<_>>().join("\n"),
                        ("mapped", 2) => format!("MAPPED {} {}", t[0], t[1]),
                        ("verb", 1) => format!("VERB {}", t[0]),
                        _ => { self.refuse(st.s, st.e, words::directive(&name)); continue }
                    };
                    for x in l.split('\n') { header.push((x.to_string(), line)); }
                }
                _ => rest.push(st),
            }
        }
        if !own_pack { if let Some(p) = &opt.pack { header.insert(0, (format!("PACK {} {}", p, if opt.version.is_empty() { "1" } else { &opt.version }), 0)); } }
        if !own_pack { let at = if opt.pack.is_some() { 1 } else { 0 }; for (i, (n, m)) in opt.imports.iter().enumerate() { header.insert(at + i, (format!("IMPORT {n} {m}"), 0)); } }
        self.out.extend(header);
        for st in rest {
            match &st.k {
                SK::Class(c) => self.class(c, st),
                SK::Pass => {}
                SK::Expr(E { k: K::Str(_), .. }) => {}
                _ => self.refuse(st.s, st.e, words::module_body()),
            }
        }
    }

    fn class(&mut self, c: &Class, st: &St) {
        for b in &c.bases { if !matches!(&b.k, K::Name(n) if ["Phase", "BaseModel", "Entity", "object"].contains(&n.as_str())) { self.refuse(b.s, b.e, words::base()); } }
        let cls = c.name.clone();
        self.own.clear();
        self.ids.clear();
        self.used.clear();
        for s in &c.body {
            match &s.k {
                SK::Ann(t, ..) => { if let K::Name(p) = &t.k { self.own.push(p.clone()); } }
                SK::Def(d) => {
                    self.own.push(d.name.clone());
                    for dec in &d.decs { if let K::Call(f, a, _) = &dec.k { if matches!(&f.k, K::Name(n) if n.starts_with("on_")) { if let Some(E { k: K::Str(p), .. }) = a.first() { self.own.push(p.clone()); self.used.push(p.clone()); } } } }
                    let body: Vec<&St> = d.body.iter().filter(|x| !matches!(&x.k, SK::Pass | SK::Expr(E { k: K::Str(_), .. }))).collect();
                    if let [St { k: SK::Return(Some(E { k: K::Str(v), .. })), .. }] = body.as_slice() { if is_entity_literal(v) { self.ids.push(d.name.clone()); } }
                }
                _ => {}
            }
        }
        for s in &c.body {
            match &s.k {
                SK::Pass | SK::Expr(E { k: K::Str(_), .. }) => {}
                SK::Ann(t, ann, dflt) => {
                    let line = self.line_of(s.s);
                    if dflt.is_some() { self.refuse(s.s, s.e, words::field_default()); continue; }
                    let K::Name(prop) = &t.k else { self.refuse(s.s, s.e, words::class_body()); continue };
                    if let Some(ty) = self.type_of(ann) { self.push(format!("PROP {cls}.{}: {ty}", c1f_name(prop)), line); }
                }
                SK::Def(d) => self.def(&cls, d, s),
                _ => self.refuse(s.s, s.e, words::class_body()),
            }
        }
        if self.exists.is_some() {
            let eg = self.first_id_in(&self.src[st.s.min(self.src.len())..st.e.min(self.src.len())]);
            for s in &c.body {
                if let SK::Ann(t, ..) = &s.k { if let K::Name(p) = &t.k { if !self.used.iter().any(|u| u == p) { self.refuse(s.s, s.e, words::field_unread(p, eg.as_deref())); } } }
            }
        }
    }

    /// the first entity id written as a literal in `entity('<id>')` in a text
    fn first_id_in(&self, text: &str) -> Option<String> {
        let mut rest = text;
        while let Some(i) = rest.find("entity('") {
            let after = &rest[i + 8..];
            let id = after.split('\'').next().unwrap_or("");
            if is_entity_literal(id) { return Some(id.to_string()); }
            rest = after;
        }
        None
    }

    /// the entity a text names, when the host can say there is none and cannot be: no `Class:key` shape, or a class (no namespace) the host and the text's own classes lack
    fn id_text_ok(&mut self, e: &E, s: &str) -> bool {
        let Some(exists) = self.exists else { return true };
        if exists(s) { return true; }
        if !is_entity_literal(s) {
            let near = self.near_id(s, exists);
            self.refuse(e.s, e.e, words::no_such_entity(near.as_deref()));
            return false;
        }
        if let (Some(class_exists), false) = (self.class_exists, s.contains("::")) {
            let class = s.split(':').next().unwrap_or("");
            let own = self.m.body.iter().any(|x| matches!(&x.k, SK::Class(c) if c.name == class));
            if !class.is_empty() && !own && !class_exists(class) { self.refuse(e.s, e.e, words::no_such_class(class)); return false; }
        }
        true
    }

    /// an existing id near a text that is no id: the `_` read as `:`, with a namespace the text itself writes
    fn near_id(&self, s: &str, exists: &dyn Fn(&str) -> bool) -> Option<String> {
        let base = s.replace('_', ":");
        let mut nss: Vec<String> = vec![];
        let mut rest = self.src;
        while let Some(i) = rest.find("::") {
            let ns: String = rest[..i].chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
            if !ns.is_empty() && !nss.contains(&ns) { nss.push(ns); }
            rest = &rest[i + 2..];
        }
        std::iter::once(base.clone()).chain(nss.iter().map(|n| format!("{n}::{base}"))).find(|c| exists(c))
    }

    fn type_of(&mut self, a: &E) -> Option<String> {
        let bad = |s: &mut Self, a: &E| { let t = s.text_of(a); s.refuse(a.s, a.e, words::type_unknown(&t)); None };
        match &a.k {
            K::Name(n) => Some(match n.as_str() {
                "str" => "text".into(), "float" | "int" | "Decimal" => "number".into(), "bool" => "bool".into(), "dict" | "Dict" | "object" => "object".into(), "Any" => "any".into(), "list" | "List" => "list of any".into(),
                c if c.chars().next().map_or(false, |x| x.is_uppercase()) => c.to_string(),
                _ => return bad(self, a),
            }),
            K::Index(b, i) => {
                let K::Name(bn) = &b.k else { return bad(self, a) };
                match bn.as_str() {
                    "list" | "List" => { let t = self.type_of(i)?; Some(format!("list of {t}")) }
                    "Ref" => { let t = self.type_of(i)?; Some(format!("ref of {t}")) }
                    "Optional" => self.type_of(i),
                    _ => bad(self, a),
                }
            }
            _ => bad(self, a),
        }
    }

    fn def(&mut self, cls: &str, d: &Def, st: &St) {
        let mut kind: Option<(&str, String, String)> = None;   // (getter|set kind, prop, key)
        let (mut lazy, mut cached, mut sched): (bool, bool, Option<String>) = (false, false, None);
        let mut is_getter = false;
        let mut bad = false;
        let first_line = d.decs.first().map_or(self.line_of(d.def_s), |x| self.line_of(x.s));
        for dec in &d.decs {
            let (name, args, kw): (String, Vec<E>, Vec<(String, E)>) = match &dec.k {
                K::Name(n) => (n.clone(), vec![], vec![]),
                K::Call(f, a, k) => match &f.k { K::Name(n) => (n.clone(), a.clone(), k.clone()), K::Attr(_, n) if n == "scheduled_job" => ("scheduled_job".into(), a.clone(), k.clone()), _ => { self.refuse(dec.s, dec.e, words::unknown_decorator(&self.text_of(f))); bad = true; continue } },
                K::Attr(_, n) if n == "scheduled_job" => ("scheduled_job".into(), vec![], vec![]),
                _ => { self.refuse(dec.s, dec.e, words::unknown_decorator(&self.text_of(dec))); bad = true; continue }
            };
            let strs: Vec<Option<String>> = args.iter().map(|a| match &a.k { K::Str(s) => Some(s.clone()), _ => None }).collect();
            match name.as_str() {
                "property" | "computed_field" => is_getter = true,
                "lazy" => lazy = true,
                "cached" => cached = true,
                "on_set" | "on_write" | "on_append" | "on_load" => {
                    let key = kw.iter().find(|(k, _)| k == "key").and_then(|(_, v)| match &v.k { K::Str(s) => Some(s.clone()), _ => None }).unwrap_or_default();
                    match strs.as_slice() { [Some(p)] if p.contains(':') => { self.refuse(dec.s, dec.e, words::decorator_id(&name)); bad = true; }
                    [Some(p)] if kw.iter().all(|(k, _)| k == "key") && (name == "on_write" || kw.is_empty()) => {
                        if kind.is_some() { self.refuse(dec.s, dec.e, words::both_kinds()); bad = true; } else { kind = Some((match name.as_str() { "on_set" => "on-setter", "on_write" => "on-write", "on_append" => "on-append", _ => "on-load" }, p.clone(), key)); }
                    } _ => { self.refuse(dec.s, dec.e, words::decorator_args(&name)); bad = true; } }
                }
                "every" => match strs.as_slice() { [Some(t)] if kw.is_empty() => sched = Some(format!("every {t}")), _ => { self.refuse(dec.s, dec.e, words::decorator_args("every")); bad = true; } },
                "offset" => {
                    let after = kw.iter().find(|(k, _)| k == "after").map(|(_, v)| v);
                    match (strs.as_slice(), after.map(|a| &a.k)) {
                        ([Some(d0)], Some(K::Str(anchor))) => match self.sub_expr(anchor, dec) { Some(t) => sched = Some(format!("offset {d0} after {t}")), None => bad = true },
                        _ => { self.refuse(dec.s, dec.e, words::decorator_args("offset")); bad = true; }
                    }
                }
                "scheduled_job" => match self.apscheduler(&strs, &kw, dec) { Some(s) => sched = Some(s), None => bad = true },
                "field_validator" | "validator" | "model_validator" | "root_validator" => { self.refuse(dec.s, dec.e, words::field_validator()); bad = true; }
                other => { self.refuse(dec.s, dec.e, words::unknown_decorator(other)); bad = true; }
            }
        }
        if bad { return; }
        if d.decs.is_empty() || (!is_getter && kind.is_none()) { self.refuse(st.s.min(d.def_s), st.h.max(d.def_s), words::no_decorator()); return; }
        if is_getter && kind.is_some() { self.refuse(d.def_s, st.h, words::both_kinds()); return; }
        let doc = self.doc_above(first_line);
        let def_line = self.line_of(d.def_s);
        // the parameters
        match d.params.first() { Some(p) if p.name == "self" => {} Some(p) => { self.refuse(p.s, p.e, words::first_param()); return; } None => { self.refuse(d.def_s, st.h, words::first_param()); return; } }
        let extra: Vec<_> = d.params.iter().skip(1).collect();
        if is_getter { if let Some(p) = extra.first() { self.refuse(p.s, p.e, words::getter_param()); return; } }
        if extra.len() > 1 { self.refuse(extra[1].s, extra[1].e, words::setter_param()); return; }
        let mut cx = Cx { subst: None, bound: vec![], depth: 0 };
        if let (Some(p), Some((_, prop, _))) = (extra.first(), &kind) { cx.subst = Some((p.name.clone(), prop.clone())); }
        for l in &doc { self.push(if l.is_empty() { "--".to_string() } else { format!("-- {l}") }, def_line); }
        if is_getter { self.getter(cls, d, lazy, cached, sched, def_line, &mut cx); }
        else { let (k, p, key) = kind.unwrap(); self.setter(cls, d, k, &p, &key, sched, def_line, &mut cx); }
    }

    fn apscheduler(&mut self, strs: &[Option<String>], kw: &[(String, E)], dec: &E) -> Option<String> {
        let kind = match strs.first() { Some(Some(k)) => k.clone(), _ => { self.refuse(dec.s, dec.e, "scheduled_job takes its trigger as a text: 'interval', 'cron' or 'date'.".into()); return None } };
        let val = |s: &mut Self, v: &E| -> Option<String> { match &v.k { K::Str(t) => Some(t.clone()), K::Int(i) => Some(i.to_string()), _ => { s.refuse(v.s, v.e, "a trigger argument is a text or a whole number.".into()); None } } };
        match kind.as_str() {
            "interval" => {
                if kw.len() != 1 { self.refuse(dec.s, dec.e, "an interval has one unit: seconds, minutes, hours or days.".into()); return None; }
                let (k, v) = &kw[0];
                let unit = match k.as_str() { "seconds" => 's', "minutes" => 'm', "hours" => 'h', "days" => 'd', _ => { self.refuse(dec.s, dec.e, "an interval has one unit: seconds, minutes, hours or days.".into()); return None } };
                let n = val(self, v)?;
                Some(format!("every {n}{unit}"))
            }
            "cron" => {
                let names = ["minute", "hour", "day", "month", "day_of_week"];
                let mut vals: Vec<Option<String>> = vec![None; 5];
                for (k, v) in kw { match names.iter().position(|n| n == k) { Some(i) => vals[i] = Some(val(self, v)?), None => { self.refuse(v.s, v.e, "a cron trigger has minute, hour, day, month and day_of_week.".into()); return None } } }
                let first = vals.iter().position(|v| v.is_some())?;
                Some(format!("every {}", vals.iter().enumerate().map(|(i, v)| v.clone().unwrap_or_else(|| if i < first { "0".into() } else { "*".into() })).collect::<Vec<_>>().join(" ")))
            }
            "date" => {
                let rd = kw.iter().find(|(k, _)| k == "run_date").map(|(_, v)| v);
                match rd.map(|v| &v.k) { Some(K::Str(a)) => { let t = self.sub_expr(a, dec)?; Some(format!("offset 0s after {t}")) } _ => { self.refuse(dec.s, dec.e, "a date trigger takes run_date='<expression>'.".into()); None } }
            }
            _ => { self.refuse(dec.s, dec.e, "the triggers are 'interval', 'cron' and 'date'.".into()); None }
        }
    }

    /// an expression written inside a text (a schedule's anchor): Python, read as such; its refusals are reported at the decorator
    fn sub_expr(&mut self, text: &str, dec: &E) -> Option<String> {
        let (e, mut diags) = super::parse::parse_expr_text(text);
        let mut sub = Em { src: text, diags: vec![], out: vec![], m: self.m, functions: self.functions, known: self.known, exists: self.exists, class_exists: self.class_exists, own: self.own.clone(), ids: self.ids.clone(), used: vec![] };
        let mut cx = Cx { subst: None, bound: vec![], depth: 0 };
        let r = match &e { Some(e) => sub.ex(e, &mut cx), None => None };
        diags.append(&mut sub.diags);
        self.used.append(&mut sub.used);
        let (line, col) = super::lex::line_col(self.src, dec.s);
        for d in diags { self.diags.push(Diag { line, col, written: text.to_string(), why: d.why }); }
        r.map(|x| x.0)
    }

    // ---- getters ------------------------------------------------------------------------------------------------------------------

    fn getter(&mut self, cls: &str, d: &Def, lazy: bool, cached: bool, sched: Option<String>, def_line: usize, cx: &mut Cx) {
        let mut arms: Vec<(Option<String>, Vec<Line>, usize)> = vec![];   // (cond, lines: locals then the value, line)
        let start = self.diags.len();
        if !self.arms(&d.body, &[], &mut arms, cx) || self.diags.len() > start { return; }
        if arms.is_empty() { self.refuse(d.def_s, d.def_s + 3, words::no_return()); return; }
        let head = format!("{cls}.{}{}{} getter:", c1f_name(&d.name), if lazy { " lazy" } else { "" }, if cached { " cached" } else { "" });
        let simple = arms.len() == 1 && arms[0].0.is_none() && arms[0].1.len() == 1;
        if simple && sched.is_none() {
            let (_, l, line) = &arms[0];
            self.push(format!("{} {}", head, l[0].0), *line);
            return;
        }
        self.push(head, def_line);
        let n = arms.len();
        for (i, (cond, lines, line)) in arms.into_iter().enumerate() {
            match cond {
                Some(c) => {
                    let kw = if i == 0 { "WHEN" } else { "ELSE WHEN" };
                    if lines.len() == 1 { self.push(format!("  {kw} {c}: {}", lines[0].0), line); }
                    else { self.push(format!("  {kw} {c}:"), line); for (t, l) in lines { self.push(format!("    {t}"), l); } }
                }
                None if n == 1 => { for (t, l) in lines { self.push(format!("  {t}"), l); } }
                None => {
                    if lines.len() == 1 { self.push(format!("  ELSE: {}", lines[0].0), line); }
                    else { self.push("  ELSE:".into(), line); for (t, l) in lines { self.push(format!("    {t}"), l); } }
                }
            }
        }
        if let Some(s) = sched { self.push(format!("  {s}"), def_line); }
    }

    /// the arms of a getter body: locals, then `return`, or an if / elif / else of those; what follows an `if` without `else` is the default arm. false: refused.
    fn arms(&mut self, body: &[St], prefix: &[Line], out: &mut Vec<(Option<String>, Vec<Line>, usize)>, cx: &mut Cx) -> bool {
        let mut pre: Vec<Line> = prefix.to_vec();
        let mut i = 0;
        while i < body.len() {
            let st = &body[i];
            let line = self.line_of(st.s);
            match &st.k {
                SK::Pass | SK::Expr(E { k: K::Str(_), .. }) => {}
                SK::Assign(t, v) => match &t.k {
                    K::Name(n) => { let Some(x) = self.ex(v, cx) else { return false }; let nm = c1f_name(n); cx.bound.push(n.clone()); pre.push((format!("{nm} = {}", x.0), line)); }
                    _ => { self.refuse(st.s, st.e, words::write_in_getter()); return false; }
                },
                SK::Return(Some(v)) => { let Some(x) = self.ex(v, cx) else { return false }; let mut ls = pre.clone(); ls.push((x.0, line)); out.push((None, ls, line)); return true; }
                SK::Return(None) => { self.refuse(st.s, st.e, words::no_return()); return false; }
                SK::If(branches, els) => {
                    let mut all_ok = true;
                    for (bi, (c, b)) in branches.iter().enumerate() {
                        let Some(cx_t) = self.ex(c, cx) else { all_ok = false; continue };
                        let mut sub: Vec<(Option<String>, Vec<Line>, usize)> = vec![];
                        let hl = self.line_of(c.s);
                        let before = self.diags.len();
                        let has_if = b.iter().any(|s| matches!(s.k, SK::If(..)));
                        if has_if { let s = b.iter().find(|s| matches!(s.k, SK::If(..))).unwrap(); self.refuse(s.s, s.h, words::nested_if()); all_ok = false; continue; }
                        let ok = self.arms(b, &pre, &mut sub, cx);
                        if !ok || self.diags.len() > before { all_ok = false; continue; }
                        if sub.len() != 1 || sub[0].0.is_some() { all_ok = false; continue; }
                        let _ = bi;
                        out.push((Some(cx_t.0), sub.remove(0).1, hl));
                    }
                    if !all_ok { return false; }
                    if let Some(eb) = els {
                        let before = self.diags.len();
                        if let Some(s) = eb.iter().find(|s| matches!(s.k, SK::If(..))) { self.refuse(s.s, s.h, words::nested_if()); return false; }
                        let mut sub = vec![];
                        let ok = self.arms(eb, &pre, &mut sub, cx);
                        if !ok || self.diags.len() > before || sub.len() != 1 { return false; }
                        let (_, ls, l) = sub.remove(0);
                        out.push((None, ls, l));
                        return true;
                    }
                    // the rest of the body is the default arm
                    if i + 1 < body.len() { return self.arms(&body[i + 1..], &pre, out, cx); }
                    return true;
                }
                SK::Aug(..) => { self.refuse(st.s, st.e, words::write_in_getter()); return false; }
                _ => { self.refuse(st.s, st.e, words::stmt_in_getter()); return false; }
            }
            i += 1;
        }
        // the body ended with no return (an empty body is a refused compound statement, already reported)
        if body.is_empty() { return false; }
        let (s, e) = body.last().map(|l| (l.s, l.e)).unwrap_or((0, 0));
        self.refuse(s, e, words::no_return());
        false
    }

    // ---- setters ----------------------------------------------------------------------------------------------------------------

    fn setter(&mut self, cls: &str, d: &Def, kind: &str, prop: &str, key: &str, sched: Option<String>, def_line: usize, cx: &mut Cx) {
        let name = setter_name(&d.name);
        let ktxt = if key.is_empty() { String::new() } else { format!("[{key}]") };
        let mut branches: Vec<(Option<String>, Vec<Line>, usize)> = vec![];   // cond None: else / always
        let body: &[St] = &d.body;
        let start = self.diags.len();
        let real: Vec<&St> = body.iter().filter(|s| !matches!(s.k, SK::Pass) && !matches!(&s.k, SK::Expr(E { k: K::Str(_), .. }))).collect();
        let has_if = real.iter().any(|s| matches!(s.k, SK::If(..)));
        if has_if {
            let idx = real.iter().position(|s| matches!(s.k, SK::If(..))).unwrap();
            if idx != 0 { let s = real[0]; self.refuse(s.s, s.e, words::before_if()); }
            else if real.len() > 1 { let s = real[1]; self.refuse(s.s, s.e, words::after_if()); }
            else if let SK::If(brs, els) = &real[0].k {
                for (c, b) in brs {
                    let Some(ct) = self.ex(c, cx) else { continue };
                    let mut lines = vec![];
                    self.stmts(b, &mut lines, 0, cx);
                    branches.push((Some(ct.0), lines, self.line_of(c.s)));
                }
                if let Some(eb) = els { let mut lines = vec![]; self.stmts(eb, &mut lines, 0, cx); branches.push((None, lines, self.line_of(eb.first().map_or(real[0].s, |s| s.s)))); }
            }
        } else {
            let mut lines = vec![];
            self.stmts(body, &mut lines, 0, cx);
            branches.push((None, lines, def_line));
        }
        if self.diags.len() > start { return; }
        self.push(format!("{cls}.{}{ktxt} {kind} {name}:", c1f_name(prop)), def_line);
        let always = !has_if;
        for (i, (cond, lines, line)) in branches.into_iter().enumerate() {
            let head = match cond { Some(c) => format!("  {} {c}:", if i == 0 { "WHEN" } else { "ELSE WHEN" }), None if always => "  ALWAYS:".to_string(), None => "  ELSE:".to_string() };
            self.push(head, line);
            for (t, l) in lines { self.push(format!("    {t}"), l); }
        }
        if let Some(s) = sched { self.push(format!("  {s}"), def_line); }
    }

    /// the statements of a setter branch or a for body, as c1f lines (the indent is in the text)
    fn stmts(&mut self, body: &[St], out: &mut Vec<Line>, depth: usize, cx: &mut Cx) {
        let pad = "  ".repeat(depth);
        for st in body {
            let line = self.line_of(st.s);
            match &st.k {
                SK::Pass | SK::Expr(E { k: K::Str(_), .. }) => {}
                SK::If(..) => self.refuse(st.s, st.h, if depth > 0 { words::if_in_for() } else { words::nested_if_setter() }),
                SK::Return(_) => self.refuse(st.s, st.e, words::return_in_setter()),
                SK::For(var, it, b) => {
                    let Some(i) = self.ex(it, cx) else { continue };
                    out.push((format!("{pad}FOR {} IN {}:", c1f_name(var), i.0), line));
                    cx.bound.push(var.clone());
                    self.stmts(b, out, depth + 1, cx);
                    cx.bound.pop();
                }
                SK::Assign(t, v) => {
                    let Some(val) = self.ex(v, cx) else { continue };
                    match &t.k {
                        K::Name(n) => { cx.bound.push(n.clone()); out.push((format!("{pad}{} = {}", c1f_name(n), val.0), line)); }
                        K::Attr(b, f) => { if !self.self_name_ok(t, b, f, false) { continue; } let Some(bt) = self.ex(b, cx) else { continue }; out.push((format!("{pad}{}.{} = {}", wrap(bt, 8), c1f_name(f), val.0), line)); }
                        K::Index(b, i) => match &i.k {
                            K::Str(k) if k.chars().all(|c| name_char(c) || c == '-') && !k.is_empty() => { let Some(bt) = self.ex(b, cx) else { continue }; out.push((format!("{pad}{}.{} = {}", wrap(bt, 8), k, val.0), line)); }
                            _ => { let (Some(bt), Some(kt)) = (self.ex(b, cx), self.ex(i, cx)) else { continue }; out.push((format!("{pad}{}.[{}] = {}", wrap(bt, 8), kt.0, val.0), line)); }
                        },
                        _ => self.refuse(t.s, t.e, words::target()),
                    }
                }
                SK::Aug(t, op, v) => {
                    if *op != "+" { self.refuse(st.s, st.e, words::aug(op)); continue; }
                    let K::Attr(b, f) = &t.k else { self.refuse(t.s, t.e, words::target()); continue };
                    if !self.self_name_ok(t, b, f, false) { continue; }
                    let (Some(bt), Some(val)) = (self.ex(b, cx), self.ex(v, cx)) else { continue };
                    out.push((format!("{pad}{}.{} += {}", wrap(bt, 8), c1f_name(f), val.0), line));
                }
                SK::Expr(E { k: K::Call(f, args, kw), s, e }) => {
                    let (s, e) = (*s, *e);
                    let K::Name(fname) = &f.k else { self.refuse(s, e, words::expression_alone()); continue };
                    match fname.as_str() {
                        "super" => { if args.is_empty() && kw.is_empty() { out.push((format!("{pad}super"), line)); } else { self.refuse(s, e, words::arity("super", "no arguments")); } }
                        "apply" | "llm_call" => {
                            if args.len() != 1 || !kw.is_empty() { self.refuse(s, e, words::arity(fname, "one value")); continue; }
                            let Some(v) = self.ex(&args[0], cx) else { continue };
                            out.push((if fname == "apply" { format!("{pad}APPLY {}", v.0) } else { format!("{pad}{} = {}", crate::fields::LLM_CALL, v.0) }, line));
                        }
                        "delete" => {
                            if args.len() != 1 || !kw.is_empty() { self.refuse(s, e, words::arity("delete", "one entity id")); continue; }
                            let Some(id) = self.ident(&args[0], cx) else { continue };
                            out.push((format!("{pad}{id} = None"), line));
                        }
                        "make" => {
                            if args.len() != 3 || !kw.is_empty() { self.refuse(s, e, words::arity("make", "the identity, the class and the props: make(<id>, cls, props)")); continue; }
                            let Some(id) = self.ident(&args[0], cx) else { continue };
                            let (Some(cls), Some(props)) = (self.ex(&args[1], cx), self.ex(&args[2], cx)) else { continue };
                            out.push((format!("{pad}{id} = make({}, {})", cls.0, props.0), line));
                        }
                        c if c.chars().next().map_or(false, |x| x.is_uppercase()) && !KINDS.contains(&c) && c != "None" => {
                            if args.len() != 1 { self.refuse(s, e, words::arity(c, "the identity first, then name=value arguments")); continue; }
                            let Some(id) = self.ident(&args[0], cx) else { continue };
                            let mut parts = vec![];
                            let mut ok = true;
                            for (k, v) in kw { match self.ex(v, cx) { Some(t) => parts.push(format!("{}: {}", c1f_name(k), t.0)), None => ok = false } }
                            if ok { out.push((format!("{pad}{id} = {c}({})", parts.join(", ")), line)); }
                        }
                        _ => { let _ = self.ex(&E { k: K::Call(f.clone(), args.clone(), kw.clone()), s, e }, cx); self.refuse_if_none(s, e); }
                    }
                }
                SK::Expr(x) => self.refuse(x.s, x.e, words::expression_alone()),
                _ => self.refuse(st.s, st.e, words::method_body()),
            }
        }
    }

    fn refuse_if_none(&mut self, s: usize, e: usize) { if self.diags.last().map_or(true, |d| d.line != self.line_of(s)) { self.refuse(s, e, words::expression_alone()); } }

    /// the identity of an entity made or removed: a literal as written, a computed id in brackets
    fn ident(&mut self, a: &E, cx: &mut Cx) -> Option<String> {
        if let K::Call(f, args, kw) = &a.k { if matches!(&f.k, K::Name(n) if n == "entity") {
            let r = self.entity_ref(a, args, kw, cx)?;
            if r.0.starts_with("${") { let inner = &r.0[2..r.0.len() - 1]; return Some(format!("({inner})")); }
            return Some(r.0);
        } }
        let x = self.ex(a, cx)?;
        Some(format!("({})", x.0))
    }
}

fn diag_len(e: &Em) -> usize { e.diags.len() }
