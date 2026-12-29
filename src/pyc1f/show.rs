//! c1f -> Python (docs/python-c1f.md): what the model is shown. A pack parsed by the engine's own parser, each expression read by the engine's own
//! expression parser and printed as Python; an expression the printer has no form for is carried as `c1f('<its text>')` and counted.
use super::emit::{is_entity_literal, py_name, PY_KEYWORDS};
use super::Shown;
use crate::expr::{Cmp, EntPart, Node, Op, V};
use crate::fields::{Getter, OnSet, LLM_CALL};
use crate::syntax::{self, Pack, Sched, VerbType, APPLY, CTOR, END, FOR, KILL, LET, SUPER};

pub fn py_str(s: &str) -> String {
    let mut o = String::from("'");
    for c in s.chars() { match c { '\\' => o.push_str("\\\\"), '\'' => o.push_str("\\'"), '\n' => o.push_str("\\n"), '\r' => o.push_str("\\r"), '\t' => o.push_str("\\t"), '\0' => o.push_str("\\x00"), c => o.push(c) } }
    o.push('\'');
    o
}

type X = (String, u8);   // the Python text and its precedence: 0 conditional, 1 or, 2 and, 3 not, 4 comparison, 5 + -, 6 * /, 7 unary minus, 8 atom
fn wrap(x: X, min: u8) -> String { if x.1 < min { format!("({})", x.0) } else { x.0 } }

fn name(n: &str) -> String { if n == "this" { "self".into() } else { py_name(n) } }

fn f_text(s: &str) -> String { s.replace('{', "{{").replace('}', "}}").replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t").replace('\0', "\\x00") }

fn py(n: &Node) -> Option<X> {
    Some(match n {
        Node::Const(v) => match v {
            V::None => ("None".into(), 8), V::Bool(b) => ((if *b { "True" } else { "False" }).into(), 8), V::Int(i) => (i.to_string(), 8),
            V::Float(f) => (format!("{f:?}"), 8), V::Str(s) => (py_str(s), 8), _ => return None,
        },
        Node::Name(n) => (name(n), 8),
        Node::List(v) => (format!("[{}]", v.iter().map(|x| py(x).map(|t| t.0)).collect::<Option<Vec<_>>>()?.join(", ")), 8),
        Node::Dict(kv) => (format!("{{{}}}", kv.iter().map(|(k, v)| py(v).map(|t| format!("{}: {}", py_str(k), t.0))).collect::<Option<Vec<_>>>()?.join(", ")), 8),
        Node::Attr(b, a) => (format!("{}.{}", wrap(py(b)?, 8), py_name(a)), 8),
        Node::Index(b, i) => (format!("{}[{}]", wrap(py(b)?, 8), py(i)?.0), 8),
        Node::Bin(op, a, b) => {
            let (s, p, l, r) = match op { Op::Add => ("+", 5, 5, 6), Op::Sub => ("-", 5, 5, 6), Op::Mul => ("*", 6, 6, 7), Op::Div => ("/", 6, 6, 7) };
            (format!("{} {} {}", wrap(py(a)?, l), s, wrap(py(b)?, r)), p)
        }
        Node::Neg(a) => { let t = wrap(py(a)?, 7); (if t.starts_with('-') { format!("-({t})") } else { format!("-{t}") }, 7) }
        Node::Not(a) => (format!("not {}", wrap(py(a)?, 3)), 3),
        Node::And(v) => (v.iter().map(|x| py(x).map(|t| wrap(t, 3))).collect::<Option<Vec<_>>>()?.join(" and "), 2),
        Node::Or(v) => (v.iter().map(|x| py(x).map(|t| wrap(t, 2))).collect::<Option<Vec<_>>>()?.join(" or "), 1),
        Node::Compare(a, ops) => {
            let mut t = wrap(py(a)?, 5);
            for (c, r) in ops {
                let s = match c { Cmp::Eq => "==", Cmp::Ne => "!=", Cmp::Lt => "<", Cmp::Le => "<=", Cmp::Gt => ">", Cmp::Ge => ">=", Cmp::In => "in", Cmp::NotIn => "not in" };
                t.push_str(&format!(" {s} {}", wrap(py(r)?, 5)));
            }
            (t, 4)
        }
        Node::Call(f, args) => (format!("{}({})", f, args.iter().map(|x| py(x).map(|t| t.0)).collect::<Option<Vec<_>>>()?.join(", ")), 8),
        Node::Comp(e, v, i, c) => {
            let (e, i) = (py(e)?, py(i)?);
            (match c { Some(c) => format!("[{} for {} in {} if {}]", e.0, py_name(v), wrap(i, 1), wrap(py(c)?, 1)), None => format!("[{} for {} in {}]", e.0, py_name(v), wrap(i, 1)) }, 8)
        }
        Node::If(a, c, b) => (format!("{} if {} else {}", wrap(py(a)?, 1), wrap(py(c)?, 1), py(b)?.0), 0),
        Node::Is(a, names, neg) => (format!("{} {} {}", wrap(py(a)?, 5), if *neg { "is not" } else { "is" }, if names.len() == 1 { names[0].clone() } else { format!("({})", names.join(", ")) }), 4),
        Node::Ent(parts) => {
            if parts.iter().all(|p| matches!(p, EntPart::Lit(_))) {
                let t: String = parts.iter().map(|p| match p { EntPart::Lit(s) => s.as_str(), _ => "" }).collect();
                if !is_entity_literal(&t) { return None; }
                (format!("entity({})", py_str(&t)), 8)
            } else {
                let mut s = String::new();
                let mut prev_key = false;
                for (i, p) in parts.iter().enumerate() {
                    match p {
                        EntPart::Lit(l) => { s.push_str(&f_text(l)); if matches!(parts.get(i + 1), Some(EntPart::Key(_))) { s.push(':'); } prev_key = false; }
                        EntPart::Key(k) => { if prev_key { s.push(':'); } s.push_str(&format!("{{{}}}", py(k)?.0)); prev_key = true; }
                    }
                }
                (format!("entity(f'{s}')"), 8)
            }
        }
        Node::Dyn(e) => (format!("entity({})", py(e)?.0), 8),
        Node::Let(..) | Node::Ctor(..) | Node::Match(..) => return None,
    })
}

pub struct Printer { pub hatched: Vec<String> }

impl Printer {
    /// an expression as Python; its text when the printer has no form for it
    fn ex(&mut self, text: &str) -> X {
        match crate::expr::parse(text) {
            Ok(n) => match py(&n) { Some(x) => x, None => self.hatch(text) },
            Err(_) => self.hatch(text),
        }
    }
    fn hatch(&mut self, text: &str) -> X { self.hatched.push(text.to_string()); (format!("c1f({})", py_str(text)), 8) }

    fn getter(&mut self, g: &Getter, out: &mut Vec<String>) {
        for l in g.doc.lines() { out.push(if l.is_empty() { "    #".into() } else { format!("    # {l}") }); }
        if g.lazy { out.push("    @lazy".into()); }
        if g.cached { out.push("    @cached".into()); }
        if let Some(s) = &g.sched { out.push(format!("    {}", self.sched(s))); }
        out.push("    @property".into());
        out.push(format!("    def {}(self):", py_name(&g.prop)));
        let single = g.parts.len() == 1 && g.parts[0].0.is_none();
        for (i, (when, block)) in g.parts.iter().enumerate() {
            let ind = if single { "        " } else { "            " };
            if !single {
                match when { Some(c) => { let c = self.ex(c); out.push(format!("        {} {}:", if i == 0 { "if" } else { "elif" }, c.0)); } None => out.push("        else:".into()) }
            }
            let lines: Vec<&str> = block.split('\n').collect();
            for (k, l) in lines.iter().enumerate() {
                if k + 1 < lines.len() {
                    match syntax::local_line(l) { Some((n, v)) => { let v = self.ex(v); out.push(format!("{ind}{} = {}", py_name(n), v.0)); } None => { let v = self.ex(l); out.push(format!("{ind}{}", v.0)); } }
                } else { let v = self.ex(l); out.push(format!("{ind}return {}", v.0)); }
            }
        }
    }

    fn sched(&mut self, s: &Sched) -> String {
        match s {
            Sched::Every { secs } => format!("@every({})", py_str(&dur(*secs))),
            Sched::Cron { text } => format!("@every({})", py_str(text)),
            Sched::After { secs, anchor } => { let a = self.ex(anchor); format!("@offset({}, after={})", py_str(&dur(*secs)), py_str(&a.0)) }
        }
    }

    fn setter(&mut self, s: &OnSet, out: &mut Vec<String>) {
        for l in s.doc.lines() { out.push(if l.is_empty() { "    #".into() } else { format!("    # {l}") }); }
        if let Some(sc) = &s.sched { out.push(format!("    {}", self.sched(sc))); }
        let kind = if s.on_write { "on_write" } else if s.on_append { "on_append" } else if s.on_load { "on_load" } else { "on_set" };
        out.push(format!("    @{kind}({}{})", py_str(&s.prop), if s.key.is_empty() { String::new() } else { format!(", key={}", py_str(&s.key)) }));
        out.push(format!("    def {}(self):", py_name(&s.name.replace('_', "__").replace('-', "_"))));
        if s.when == "True" && s.els.is_empty() { self.writes(&s.writes, 2, out); return; }
        let c = self.ex(&s.when);
        out.push(format!("        if {}:", c.0));
        self.writes(&s.writes, 3, out);
        for (c, w) in &s.els {
            if c == "True" { out.push("        else:".into()); } else { let c = self.ex(c); out.push(format!("        elif {}:", c.0)); }
            self.writes(w, 3, out);
        }
    }

    fn writes(&mut self, ws: &[(String, String, String)], depth: usize, out: &mut Vec<String>) {
        let mut d = depth;
        let before = out.len();
        for (t, f, v) in ws {
            let pad = "    ".repeat(d);
            if t == FOR { let it = self.ex(v); out.push(format!("{pad}for {} in {}:", py_name(f), it.0)); d += 1; continue; }
            if t == END { d = d.saturating_sub(1); continue; }
            let line = if t == LET { let v = self.ex(v); format!("{} = {}", py_name(f), v.0) }
                else if t == APPLY { let v = self.ex(v); if f.is_empty() { format!("apply({})", v.0) } else { let l = self.ex(f); format!("{} = eval({})", l.0, v.0) } }
                else if t == SUPER { "super()".into() }
                else if t == LLM_CALL { let v = self.ex(v); format!("llm_call({})", v.0) }
                else if f == CTOR {
                    let (cn, idn) = (crate::expr::parse_ctor(v), crate::expr::parse(t));
                    match (&cn, &idn) {
                        (Ok(Node::Ctor(cls, args)), Ok(id)) => match (py(id), args.iter().map(|(k, a)| py(a).map(|x| format!("{}={}", py_name(k), x.0))).collect::<Option<Vec<_>>>()) {
                            (Some(i), Some(a)) => format!("{cls}({}{}{})", i.0, if a.is_empty() { "" } else { ", " }, a.join(", ")),
                            _ => self.line_hatch(&format!("{t} = {v}")),
                        },
                        (Ok(Node::Call(m, a)), Ok(id)) if m == crate::expr::MAKE && a.len() == 2 => match (py(id), py(&a[0]), py(&a[1])) {
                            (Some(i), Some(c), Some(p)) => format!("make({}, {}, {})", i.0, c.0, p.0),
                            _ => self.line_hatch(&format!("{t} = {v}")),
                        },
                        _ => self.line_hatch(&format!("{t} = {v}")),
                    }
                }
                else if f == KILL { if v.trim() == "None" { match crate::expr::parse(t).ok().and_then(|n| py(&n)) { Some(i) => format!("delete({})", i.0), None => self.line_hatch(&format!("{t} = {v}")) } } else { self.line_hatch(&format!("{t} = {v}")) } }
                else {
                    let append = f.starts_with(syntax::APPEND);
                    let field = syntax::written(f);
                    let key = field.strip_prefix('[').and_then(|k| k.strip_suffix(']')).and_then(|k| crate::expr::parse(k).ok()).and_then(|n| py(&n));
                    let dotted = if field.contains('-') { Some(format!("[{}]", py_str(field))) } else if field.starts_with('[') { key.map(|k| format!("[{}]", k.0)) } else { Some(format!(".{}", py_name(field))) };
                    match (crate::expr::parse(t).ok().and_then(|n| py(&n)), crate::expr::parse(v).ok().and_then(|n| py(&n)), dotted) {
                        (Some(tt), Some(vv), Some(d)) => format!("{}{} {}= {}", wrap(tt, 8), d, if append { "+" } else { "" }, vv.0),
                        _ => self.line_hatch(&format!("{t}.{field} {}= {v}", if append { "+" } else { "" })),
                    }
                };
            out.push(format!("{pad}{line}"));
        }
        if out.len() == before { out.push(format!("{}pass", "    ".repeat(depth))); }
    }

    fn line_hatch(&mut self, text: &str) -> String { self.hatched.push(text.to_string()); format!("c1f_line({})", py_str(text)) }
}

fn dur(secs: f64) -> String {
    if secs.fract() != 0.0 { return format!("{secs}s"); }
    let s = secs as i64;
    if s != 0 && s % 86400 == 0 { format!("{}d", s / 86400) } else if s != 0 && s % 3600 == 0 { format!("{}h", s / 3600) } else if s != 0 && s % 60 == 0 { format!("{}m", s / 60) } else { format!("{s}s") }
}

fn ty(t: &VerbType) -> String {
    match t {
        VerbType::Text => "str".into(), VerbType::Number => "float".into(), VerbType::Bool => "bool".into(), VerbType::Object => "dict".into(), VerbType::Any => "Any".into(),
        VerbType::List(x) => format!("list[{}]", ty(x)), VerbType::Ref(x) => format!("Ref[{}]", ty(x)), VerbType::Class(c) => c.clone(),
    }
}

fn verb_text(v: &syntax::VerbSig) -> String {
    let args: Vec<String> = v.args.iter().map(|a| {
        let d = match &a.default { None => String::new(), Some(serde_json::Value::Null) => " = none".into(), Some(serde_json::Value::Bool(b)) => format!(" = {b}"), Some(serde_json::Value::String(s)) => format!(" = '{s}'"), Some(x) => format!(" = {x}") };
        format!("{}: {}{}", a.name, a.ty.name(), d)
    }).collect();
    format!("{}.{}({})", v.cls, v.verb, args.join(", "))
}

pub fn show(src: &str) -> Result<Shown, String> {
    let p: Pack = syntax::parse_full(src)?;
    let mut pr = Printer { hatched: vec![] };
    let mut out: Vec<String> = vec![];
    if let Some(n) = &p.name { out.push(format!("pack({}, {})", py_str(n), py_str(&p.version))); }
    for (n, m) in &p.imports { out.push(format!("requires({}, {m})", py_str(n))); }
    if let Some(ns) = &p.ns { out.push(format!("namespace({})", py_str(ns))); }
    let list = |name: &str, v: &[String], out: &mut Vec<String>| if !v.is_empty() { out.push(format!("{name}({})", v.iter().map(|c| py_str(c)).collect::<Vec<_>>().join(", "))); };
    list("export", &p.exports, &mut out);
    list("resident", &p.residents, &mut out);
    list("virtual", &p.virtuals, &mut out);
    for (c, m) in &p.mapped { out.push(format!("mapped({}, {})", py_str(c), py_str(m))); }
    for v in &p.verbs { out.push(format!("verb({})", py_str(&verb_text(v)))); }
    let mut classes: Vec<String> = vec![];
    for c in p.props.iter().map(|x| &x.cls).chain(p.getters.iter().map(|x| &x.cls)).chain(p.setters.iter().map(|x| &x.cls)) { if !classes.contains(c) { classes.push(c.clone()); } }
    for c in &classes {
        if !out.is_empty() { out.push(String::new()); }
        out.push(format!("class {}:", c));
        let mut body = 0;
        for pr_ in p.props.iter().filter(|x| &x.cls == c) { out.push(format!("    {}: {}", py_name(&pr_.prop), ty(&pr_.ty))); body += 1; }
        for g in p.getters.iter().filter(|x| &x.cls == c) { if body > 0 { out.push(String::new()); } pr.getter(g, &mut out); body += 1; }
        for s in p.setters.iter().filter(|x| &x.cls == c) { if body > 0 { out.push(String::new()); } pr.setter(s, &mut out); body += 1; }
    }
    let _ = PY_KEYWORDS;
    let mut text = out.join("\n");
    text.push('\n');
    Ok(Shown { python: text, hatched: pr.hatched })
}
