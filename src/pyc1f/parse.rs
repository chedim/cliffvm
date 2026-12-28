//! The Python parser of the subset (docs/python-c1f.md): a syntax tree with the span of every node. What Python has and the engine has no form for is
//! refused here, in the transpiler's own words (`words.rs`), at the place it was written; a refusal does not stop the parse (a syntax error does).
use super::lex::{self, diag, Comment, FPart, Tok, T};
use super::{words, Diag};

#[derive(Clone, Debug)]
pub struct E { pub k: K, pub s: usize, pub e: usize }
#[derive(Clone, Debug)]
pub enum FP { Lit(String), Hole(E) }
#[derive(Clone, Debug)]
pub enum K {
    Int(i64), Float(f64), Str(String), FStr(Vec<FP>), Name(String),
    List(Vec<E>), Tuple(Vec<E>), Dict(Vec<(E, E)>),
    Attr(Box<E>, String), Index(Box<E>, Box<E>), Slice(Option<Box<E>>, Option<Box<E>>),
    Call(Box<E>, Vec<E>, Vec<(String, E)>),
    Bin(&'static str, Box<E>, Box<E>), Neg(Box<E>), Not(Box<E>), And(Vec<E>), Or(Vec<E>),
    Cmp(Box<E>, Vec<(&'static str, E)>), IfExp(Box<E>, Box<E>, Box<E>),
    Comp(Box<E>, String, Box<E>, Option<Box<E>>),
    /// something refused: the refusal is already recorded
    Bad,
}
#[derive(Clone, Debug)]
pub struct St { pub k: SK, pub s: usize, pub e: usize, /** end of a compound statement's header, its `:` included */ pub h: usize }
#[derive(Clone, Debug)]
pub enum SK {
    Expr(E), Assign(E, E), Aug(E, &'static str, E), Ann(E, E, Option<E>), Return(Option<E>), Pass,
    If(Vec<(E, Vec<St>)>, Option<Vec<St>>), For(String, E, Vec<St>),
    Def(Box<Def>), Class(Box<Class>),
}
#[derive(Clone, Debug)]
pub struct Param { pub name: String, pub s: usize, pub e: usize }
#[derive(Clone, Debug)]
pub struct Def { pub name: String, pub params: Vec<Param>, pub decs: Vec<E>, pub body: Vec<St>, pub def_s: usize }
#[derive(Clone, Debug)]
pub struct Class { pub name: String, pub bases: Vec<E>, pub body: Vec<St> }

pub struct Module { pub body: Vec<St>, pub comments: Vec<Comment> }

/// The libraries the model may name: their imports are ignored (the shapes of their APIs are the ones the page maps)
const LIBS: [&str; 10] = ["pydantic", "typing", "django", "apscheduler", "dataclasses", "__future__", "abc", "enum", "functools", "collections"];

struct P<'a> { src: &'a str, t: Vec<Tok>, i: usize, diags: Vec<Diag> }
type R<X> = Result<X, Diag>;

fn desc(t: &T) -> String {
    match t {
        T::Name(n) => format!("the name {n}"), T::Int(_) | T::Float(_) => "a number".into(), T::Str(_) | T::FStr(_) => "a text".into(),
        T::Op(o) => format!("'{o}'"), T::Newline => "end of line".into(), T::Indent => "an indent".into(), T::Dedent => "a dedent".into(), T::End => "the end".into(),
    }
}

pub fn parse_module(src: &str) -> (Option<Module>, Vec<Diag>) {
    let (toks, comments) = match lex::lex(src, 0, src.len(), true) { Ok(x) => x, Err(d) => return (None, vec![d]) };
    let mut p = P { src, t: toks, i: 0, diags: vec![] };
    let mut body = vec![];
    let r = (|| -> R<()> {
        while !p.at_end() { if p.is_nl() { p.i += 1; continue; } body.extend(p.stmt()?); }
        Ok(())
    })();
    match r { Ok(()) => (Some(Module { body, comments }), p.diags), Err(d) => { p.diags.push(d); (None, p.diags) } }
}

impl<'a> P<'a> {
    fn tok(&self) -> &Tok { &self.t[self.i.min(self.t.len() - 1)] }
    fn kind(&self) -> &T { &self.tok().t }
    fn at_end(&self) -> bool { matches!(self.kind(), T::End) }
    fn is_nl(&self) -> bool { matches!(self.kind(), T::Newline) }
    fn is_op(&self, o: &str) -> bool { matches!(self.kind(), T::Op(x) if *x == o) }
    fn is_name(&self, n: &str) -> bool { matches!(self.kind(), T::Name(x) if x == n) }
    fn peek_op(&self, k: usize, o: &str) -> bool { matches!(self.t.get(self.i + k).map(|t| &t.t), Some(T::Op(x)) if *x == o) }
    fn last_e(&self) -> usize { if self.i == 0 { 0 } else { self.t[self.i - 1].e } }
    fn err<X>(&self, what: String) -> R<X> { let t = self.tok(); Err(diag(self.src, t.s, t.e.max(t.s + 1).min(self.src.len().max(t.s)), format!("not valid Python: {what}."))) }
    fn expect_op(&mut self, o: &str, what: &str) -> R<()> {
        if self.is_op(o) { self.i += 1; Ok(()) } else { let d = desc(self.kind()); self.err(format!("expected {what}, found {d}")) }
    }
    fn refuse(&mut self, s: usize, e: usize, why: String) { self.diags.push(diag(self.src, s, e, why)); }
    fn bad(&mut self, s: usize, e: usize, why: String) -> E { self.refuse(s, e, why); E { k: K::Bad, s, e } }
    fn src_of(&self, s: usize, e: usize) -> &str { &self.src[s..e] }

    // ---- statements ----------------------------------------------------------------------------------------------------------------

    /// one statement line (several simple statements joined by `;` give several), or one compound statement
    fn stmt(&mut self) -> R<Vec<St>> {
        let (s, kw) = (self.tok().s, match self.kind() { T::Name(n) => n.clone(), T::Op("@") => "@".to_string(), _ => String::new() });
        match kw.as_str() {
            "@" | "def" | "class" => Ok(self.def_or_class()?.into_iter().collect()),
            "async" => { let h = self.header_end(); self.refuse(s, h, words::async_()); self.skip_block()?; Ok(vec![]) }
            "if" => Ok(vec![self.if_stmt()?]),
            "for" => Ok(vec![self.for_stmt()?]),
            "while" => { let h = self.header_end(); self.refuse(s, h, words::while_()); self.skip_block()?; Ok(vec![]) }
            "try" => {
                let h = self.header_end(); self.refuse(s, h, words::try_()); self.skip_block()?;
                while ["except", "finally", "else"].iter().any(|k| self.is_name(k)) { self.header_end(); self.skip_block()?; }
                Ok(vec![])
            }
            "with" => { let h = self.header_end(); self.refuse(s, h, words::with_()); self.skip_block()?; Ok(vec![]) }
            "match" if matches!(self.t.get(self.i + 1).map(|t| &t.t), Some(T::Name(_) | T::Int(_) | T::Str(_))) => { let h = self.header_end(); self.refuse(s, h, words::match_()); self.skip_block()?; Ok(vec![]) }
            _ => self.simple_line(),
        }
    }

    /// the token index past the `:` that ends the header being read (brackets skipped); the position of the header's end in the text
    fn header_end(&mut self) -> usize {
        let (mut d, mut j) = (0i32, self.i);
        while j < self.t.len() {
            match &self.t[j].t { T::Op("(" | "[" | "{") => d += 1, T::Op(")" | "]" | "}") => d -= 1, T::Op(":") if d == 0 => break, T::Newline | T::End => break, _ => {} }
            j += 1;
        }
        let e = if j < self.t.len() { self.t[j].e } else { self.src.len() };
        self.i = (j + 1).min(self.t.len() - 1);
        e
    }

    /// the block after a header already read: dropped
    fn skip_block(&mut self) -> R<()> {
        if self.is_nl() {
            self.i += 1;
            if matches!(self.kind(), T::Indent) {
                let mut d = 0i32;
                loop {
                    match self.kind() { T::Indent => d += 1, T::Dedent => { d -= 1; if d == 0 { self.i += 1; break; } } T::End => break, _ => {} }
                    self.i += 1;
                }
            }
        } else { while !self.is_nl() && !self.at_end() { self.i += 1; } if self.is_nl() { self.i += 1; } }
        Ok(())
    }

    fn block(&mut self) -> R<Vec<St>> {
        let mut out = vec![];
        if self.is_nl() {
            self.i += 1;
            if !matches!(self.kind(), T::Indent) { return self.err("expected an indented block".to_string()); }
            self.i += 1;
            while !matches!(self.kind(), T::Dedent | T::End) { if self.is_nl() { self.i += 1; continue; } out.extend(self.stmt()?); }
            if matches!(self.kind(), T::Dedent) { self.i += 1; }
        } else { out.extend(self.simple_line()?); }
        Ok(out)
    }

    fn if_stmt(&mut self) -> R<St> {
        let s = self.tok().s;
        let (mut arms, mut els, mut h0) = (vec![], None, 0);
        loop {
            self.i += 1;   // `if` / `elif`
            let c = self.expr()?;
            self.expect_op(":", "':'")?;
            if arms.is_empty() { h0 = self.last_e(); }
            let b = self.block()?;
            arms.push((c, b));
            if self.is_name("elif") { continue; }
            if self.is_name("else") { self.i += 1; self.expect_op(":", "':'")?; els = Some(self.block()?); }
            break;
        }
        Ok(St { k: SK::If(arms, els), s, e: self.last_e(), h: h0 })
    }

    fn for_stmt(&mut self) -> R<St> {
        let s = self.tok().s;
        self.i += 1;
        let (ts, var) = match self.kind().clone() { T::Name(n) => { let t = self.tok().s; self.i += 1; (t, n) } _ => { let d = desc(self.kind()); return self.err(format!("expected a name, found {d}")); } };
        if self.is_op(",") { let e = self.tok().e; self.refuse(ts, e, words::one_name_loop()); while !self.is_name("in") && !self.is_nl() && !self.at_end() { self.i += 1; } }
        if !self.is_name("in") { let d = desc(self.kind()); return self.err(format!("expected 'in', found {d}")); }
        self.i += 1;
        let it = self.expr()?;
        self.expect_op(":", "':'")?;
        let h = self.last_e();
        let body = self.block()?;
        Ok(St { k: SK::For(var, it, body), s, e: self.last_e(), h })
    }

    fn def_or_class(&mut self) -> R<Option<St>> {
        let s = self.tok().s;
        let mut decs = vec![];
        while self.is_op("@") {
            let at = self.tok().s;
            self.i += 1;
            let mut d = self.expr()?;
            d.s = at;
            decs.push(d);
            if !self.is_nl() { let d = desc(self.kind()); return self.err(format!("expected end of line, found {d}")); }
            self.i += 1;
        }
        let def_s = self.tok().s;
        if self.is_name("async") { let h = self.header_end(); self.refuse(def_s, h, words::async_()); self.skip_block()?; return Ok(None); }
        if self.is_name("class") {
            self.i += 1;
            let name = match self.kind().clone() { T::Name(n) => { self.i += 1; n } _ => { let d = desc(self.kind()); return self.err(format!("expected a name, found {d}")); } };
            let mut bases = vec![];
            if self.is_op("(") {
                self.i += 1;
                while !self.is_op(")") {
                    if matches!(self.kind(), T::Name(_)) && self.peek_op(1, "=") { let (a, b) = (self.tok().s, self.tok().e); self.refuse(a, b, words::class_keyword()); self.i += 2; self.expr()?; }
                    else { bases.push(self.expr()?); }
                    if self.is_op(",") { self.i += 1; } else if !self.is_op(")") { let d = desc(self.kind()); return self.err(format!("expected ',' or ')', found {d}")); }
                }
                self.i += 1;
            }
            if !self.is_op(":") { let d = desc(self.kind()); return self.err(format!("expected ':' or '(', found {d}")); }
            self.i += 1;
            let h = self.last_e();
            let body = self.block()?;
            return Ok(Some(St { k: SK::Class(Box::new(Class { name, bases, body })), s, e: self.last_e(), h }));
        }
        if !self.is_name("def") { let d = desc(self.kind()); return self.err(format!("expected 'def' or 'class', found {d}")); }
        self.i += 1;
        let name = match self.kind().clone() { T::Name(n) => { self.i += 1; n } _ => { let d = desc(self.kind()); return self.err(format!("expected a name, found {d}")); } };
        self.expect_op("(", "'('")?;
        let mut params = vec![];
        while !self.is_op(")") {
            let (ps, pe) = (self.tok().s, self.tok().e);
            if self.is_op("*") || self.is_op("**") { self.refuse(ps, pe + 1, words::star_param()); self.i += 1; }
            let pname = match self.kind().clone() { T::Name(n) => { self.i += 1; n } _ => { let d = desc(self.kind()); return self.err(format!("expected a parameter name, found {d}")); } };
            let pe = self.last_e();
            if self.is_op(":") { self.i += 1; self.expr()?; }
            if self.is_op("=") { self.i += 1; let a = self.tok().s; self.expr()?; let b = self.last_e(); self.refuse(a, b, words::param_default()); }
            params.push(Param { name: pname, s: ps, e: pe });
            if self.is_op(",") { self.i += 1; } else if !self.is_op(")") { let d = desc(self.kind()); return self.err(format!("expected ',' or ')', found {d}")); }
        }
        self.i += 1;
        if self.is_op("->") { self.i += 1; self.expr()?; }
        self.expect_op(":", "':'")?;
        let h = self.last_e();
        let body = self.block()?;
        Ok(Some(St { k: SK::Def(Box::new(Def { name, params, decs, body, def_s })), s, e: self.last_e(), h }))
    }

    fn simple_line(&mut self) -> R<Vec<St>> {
        let mut out = vec![];
        loop {
            if let Some(s) = self.simple()? { out.push(s); }
            if self.is_op(";") { self.i += 1; if self.is_nl() { break; } continue; }
            break;
        }
        if self.is_nl() { self.i += 1; } else if !self.at_end() && !matches!(self.kind(), T::Dedent) { let d = desc(self.kind()); return self.err(format!("expected end of line, found {d}")); }
        Ok(out)
    }

    fn simple_end(&self) -> bool { self.is_nl() || self.at_end() || self.is_op(";") || matches!(self.kind(), T::Dedent) }

    fn simple(&mut self) -> R<Option<St>> {
        let s = self.tok().s;
        let kw = match self.kind() { T::Name(n) => n.clone(), _ => String::new() };
        let done = |p: &P, k: SK| Some(St { k, s, e: p.last_e(), h: 0 });
        match kw.as_str() {
            "pass" => { self.i += 1; Ok(done(self, SK::Pass)) }
            "return" => { self.i += 1; let v = if self.simple_end() { None } else { Some(self.exprs()?) }; Ok(done(self, SK::Return(v))) }
            "break" | "continue" => { self.i += 1; let e = self.last_e(); self.refuse(s, e, words::break_()); Ok(None) }
            "global" | "nonlocal" => { while !self.simple_end() { self.i += 1; } let e = self.last_e(); self.refuse(s, e, words::global()); Ok(None) }
            "raise" => { self.i += 1; if !self.simple_end() { self.exprs()?; } let e = self.last_e(); self.refuse(s, e, words::try_()); Ok(None) }
            "assert" => { self.i += 1; self.exprs()?; let e = self.last_e(); self.refuse(s, e, words::assert()); Ok(None) }
            "del" => { self.i += 1; self.exprs()?; let e = self.last_e(); self.refuse(s, e, words::del()); Ok(None) }
            "yield" => { while !self.simple_end() { self.i += 1; } let e = self.last_e(); self.refuse(s, e, words::async_yield()); Ok(None) }
            "import" | "from" => {
                let from = kw == "from";
                self.i += 1;
                let mut m = String::new();
                while !self.simple_end() && !(from && self.is_name("import")) { match self.kind() { T::Name(n) => m.push_str(n), T::Op(o) => m.push_str(o), _ => {} } self.i += 1; }
                if from { while !self.simple_end() { self.i += 1; } }
                else { while !self.simple_end() { self.i += 1; } }
                let e = self.last_e();
                let root = m.split('.').next().unwrap_or("").to_string();
                if !LIBS.contains(&root.as_str()) { self.refuse(s, e, words::import(&root)); }
                Ok(done(self, SK::Pass))
            }
            _ => {
                let lhs = self.exprs()?;
                if self.is_op("=") {
                    let mut tgt = lhs; 
                    self.i += 1;
                    let mut rhs = self.exprs()?;
                    while self.is_op("=") { let (a, b) = (tgt.s, rhs.e); self.refuse(a, b, words::chain()); self.i += 1; tgt = rhs; rhs = self.exprs()?; }
                    if matches!(tgt.k, K::Tuple(_)) { let (a, b) = (tgt.s, tgt.e); self.refuse(a, b, words::chain()); return Ok(None); }
                    return Ok(done(self, SK::Assign(tgt, rhs)));
                }
                if let T::Op(o) = self.kind().clone() {
                    if o.len() >= 2 && o.ends_with('=') && !["==", "!=", "<=", ">=", ":="].contains(&o) {
                        self.i += 1;
                        let rhs = self.exprs()?;
                        let op: &'static str = match o { "+=" => "+", "-=" => "-", "*=" => "*", "/=" => "/", "%=" => "%", "//=" => "//", "**=" => "**", _ => "?" };
                        return Ok(done(self, SK::Aug(lhs, op, rhs)));
                    }
                    if o == ":" {
                        self.i += 1;
                        let ann = self.expr()?;
                        let dflt = if self.is_op("=") { self.i += 1; Some(self.expr()?) } else { None };
                        return Ok(done(self, SK::Ann(lhs, ann, dflt)));
                    }
                }
                Ok(done(self, SK::Expr(lhs)))
            }
        }
    }

    // ---- expressions ---------------------------------------------------------------------------------------------------------------

    /// one expression, or a tuple `a, b`
    fn exprs(&mut self) -> R<E> {
        let first = self.expr()?;
        if !self.is_op(",") { return Ok(first); }
        let s = first.s;
        let mut v = vec![first];
        while self.is_op(",") { self.i += 1; if self.simple_end() || self.is_op("=") || self.is_op(")") { break; } v.push(self.expr()?); }
        Ok(E { k: K::Tuple(v), s, e: self.last_e() })
    }

    fn expr(&mut self) -> R<E> {
        if self.is_name("lambda") {
            let s = self.tok().s;
            self.i += 1;
            while !self.is_op(":") && !self.simple_end() { self.i += 1; }
            if self.is_op(":") { self.i += 1; }
            self.expr()?;
            let e = self.last_e();
            return Ok(self.bad(s, e, words::lambda()));
        }
        let a = self.or_test()?;
        if self.is_name("if") {
            self.i += 1;
            let c = self.or_test()?;
            if !self.is_name("else") { return self.err("expected 'else' of the conditional expression".to_string()); }
            self.i += 1;
            let b = self.expr()?;
            return Ok(E { s: a.s, e: b.e, k: K::IfExp(Box::new(a), Box::new(c), Box::new(b)) });
        }
        Ok(a)
    }

    fn or_test(&mut self) -> R<E> {
        let a = self.and_test()?;
        if !self.is_name("or") { return Ok(a); }
        let (s, mut v) = (a.s, vec![a]);
        while self.is_name("or") { self.i += 1; v.push(self.and_test()?); }
        Ok(E { s, e: self.last_e(), k: K::Or(v) })
    }
    fn and_test(&mut self) -> R<E> {
        let a = self.not_test()?;
        if !self.is_name("and") { return Ok(a); }
        let (s, mut v) = (a.s, vec![a]);
        while self.is_name("and") { self.i += 1; v.push(self.not_test()?); }
        Ok(E { s, e: self.last_e(), k: K::And(v) })
    }
    fn not_test(&mut self) -> R<E> {
        if self.is_name("not") { let s = self.tok().s; self.i += 1; let a = self.not_test()?; return Ok(E { s, e: a.e, k: K::Not(Box::new(a)) }); }
        self.comparison()
    }
    fn comparison(&mut self) -> R<E> {
        let a = self.arith_or()?;
        let mut ops: Vec<(&'static str, E)> = vec![];
        loop {
            let op: &'static str = match self.kind() {
                T::Op("==") => "==", T::Op("!=") => "!=", T::Op("<") => "<", T::Op("<=") => "<=", T::Op(">") => ">", T::Op(">=") => ">=",
                T::Name(n) if n == "in" => "in",
                T::Name(n) if n == "is" => if matches!(self.t.get(self.i + 1).map(|t| &t.t), Some(T::Name(x)) if x == "not") { self.i += 1; "is not" } else { "is" },
                T::Name(n) if n == "not" && matches!(self.t.get(self.i + 1).map(|t| &t.t), Some(T::Name(x)) if x == "in") => { self.i += 1; "not in" }
                _ => break,
            };
            self.i += 1;
            ops.push((op, self.arith_or()?));
        }
        if ops.is_empty() { Ok(a) } else { Ok(E { s: a.s, e: self.last_e(), k: K::Cmp(Box::new(a), ops) }) }
    }
    /// `|`, `^`, `&` and the shifts: not operators here
    fn arith_or(&mut self) -> R<E> {
        let a = self.arith()?;
        if let T::Op(o @ ("|" | "^" | "&" | "<<" | ">>")) = self.kind().clone() {
            let s = a.s;
            self.i += 1;
            let b = self.arith()?;
            return Ok(self.bad(s, b.e, words::operator(o)));
        }
        Ok(a)
    }
    fn arith(&mut self) -> R<E> {
        let mut a = self.term()?;
        loop {
            let op: &'static str = match self.kind() { T::Op("+") => "+", T::Op("-") => "-", _ => break };
            self.i += 1;
            let b = self.term()?;
            a = E { s: a.s, e: b.e, k: K::Bin(op, Box::new(a), Box::new(b)) };
        }
        Ok(a)
    }
    fn term(&mut self) -> R<E> {
        let mut a = self.factor()?;
        loop {
            let op: &'static str = match self.kind() { T::Op("*") => "*", T::Op("/") => "/", T::Op("//") => "//", T::Op("%") => "%", T::Op("@") => "@", _ => break };
            self.i += 1;
            let b = self.factor()?;
            if matches!(op, "//" | "%" | "@") { a = self.bad(a.s, b.e, words::operator(op)); } else { a = E { s: a.s, e: b.e, k: K::Bin(op, Box::new(a), Box::new(b)) }; }
        }
        Ok(a)
    }
    fn factor(&mut self) -> R<E> {
        if self.is_op("-") { let s = self.tok().s; self.i += 1; let a = self.factor()?; return Ok(E { s, e: a.e, k: K::Neg(Box::new(a)) }); }
        if self.is_op("+") || self.is_op("~") { let s = self.tok().s; let o = if self.is_op("+") { "+" } else { "~" }; self.i += 1; let a = self.factor()?; return Ok(self.bad(s, a.e, words::unary(o))); }
        let a = self.primary()?;
        if self.is_op("**") { self.i += 1; let b = self.factor()?; return Ok(self.bad(a.s, b.e, words::operator("**"))); }
        Ok(a)
    }

    fn primary(&mut self) -> R<E> {
        let mut a = self.atom()?;
        loop {
            if self.is_op(".") {
                self.i += 1;
                match self.kind().clone() { T::Name(n) => { self.i += 1; a = E { s: a.s, e: self.last_e(), k: K::Attr(Box::new(a), n) }; } _ => { let d = desc(self.kind()); return self.err(format!("expected a name after '.', found {d}")); } }
            } else if self.is_op("(") {
                self.i += 1;
                let (mut args, mut kw) = (vec![], vec![]);
                while !self.is_op(")") {
                    if self.is_op("*") || self.is_op("**") { let s = self.tok().s; self.i += 1; let v = self.expr()?; let _ = self.bad(s, v.e, words::starred()); }
                    else if matches!(self.kind(), T::Name(_)) && self.peek_op(1, "=") {
                        let n = match self.kind().clone() { T::Name(n) => n, _ => unreachable!() };
                        self.i += 2;
                        kw.push((n, self.expr()?));
                    } else {
                        let v = self.expr()?;
                        if self.is_name("for") { let r = self.comp_tail(v.clone(), v.s)?; let (s, e) = (r.s, r.e); let _ = e; args.push(r); let _ = s; }
                        else if self.is_op(":=") { self.i += 1; let w = self.expr()?; args.push(self.bad(v.s, w.e, words::walrus())); }
                        else { args.push(v); }
                    }
                    if self.is_op(",") { self.i += 1; } else if !self.is_op(")") { let d = desc(self.kind()); return self.err(format!("expected ',' or ')', found {d}")); }
                }
                self.i += 1;
                a = E { s: a.s, e: self.last_e(), k: K::Call(Box::new(a), args, kw) };
            } else if self.is_op("[") {
                self.i += 1;
                let lo = if self.is_op(":") { None } else { Some(self.expr()?) };
                if self.is_op(":") {
                    self.i += 1;
                    let hi = if self.is_op("]") || self.is_op(":") { None } else { Some(self.expr()?) };
                    if self.is_op(":") { self.i += 1; if !self.is_op("]") { self.expr()?; } }
                    self.expect_op("]", "']'")?;
                    a = E { s: a.s, e: self.last_e(), k: K::Index(Box::new(a), Box::new(E { s: 0, e: 0, k: K::Slice(lo.map(Box::new), hi.map(Box::new)) })) };
                } else {
                    self.expect_op("]", "']'")?;
                    a = E { s: a.s, e: self.last_e(), k: K::Index(Box::new(a), Box::new(lo.unwrap())) };
                }
            } else { break; }
        }
        Ok(a)
    }

    /// after the element of a comprehension, at `for`: `for v in it [if c]...`; the result is a `Comp` (a `[`...`]` comprehension) or refused
    fn comp_tail(&mut self, elt: E, s: usize) -> R<E> {
        self.i += 1;   // for
        let var = match self.kind().clone() { T::Name(n) => { self.i += 1; n } _ => { let d = desc(self.kind()); return self.err(format!("expected a name, found {d}")); } };
        let mut multi = false;
        if self.is_op(",") { multi = true; while !self.is_name("in") && !self.simple_end() { self.i += 1; } }
        if !self.is_name("in") { let d = desc(self.kind()); return self.err(format!("expected 'in', found {d}")); }
        self.i += 1;
        let it = self.or_test()?;
        let mut conds = vec![];
        while self.is_name("if") { self.i += 1; conds.push(self.or_test()?); }
        if self.is_name("for") { multi = true; while !self.is_op("]") && !self.is_op(")") && !self.is_op("}") && !self.simple_end() { self.i += 1; } }
        let e = if multi && self.is_op("]") { self.tok().e } else { self.last_e() };
        if multi { return Ok(self.bad(s, e, words::comp_shape())); }
        let cond = match conds.len() { 0 => None, 1 => Some(Box::new(conds.pop().unwrap())), _ => { let (cs, ce) = (conds[0].s, conds.last().unwrap().e); Some(Box::new(E { s: cs, e: ce, k: K::And(conds) })) } };
        Ok(E { s, e, k: K::Comp(Box::new(elt), var, Box::new(it), cond) })
    }

    fn atom(&mut self) -> R<E> {
        let tok = self.tok().clone();
        let (s, e) = (tok.s, tok.e);
        match tok.t {
            T::Name(n) => {
                if ["if", "else", "elif", "for", "in", "while", "def", "class", "return", "is", "and", "or", "not", "import", "from", "try", "except", "finally", "with", "as", "pass", "break", "continue", "global", "nonlocal", "raise", "assert", "del", "yield", "await", "async"].contains(&n.as_str()) && n != "not" {
                    if n == "await" { self.i += 1; let v = self.primary()?; return Ok(self.bad(s, v.e, words::async_yield())); }
                    return self.err(format!("expected an expression, found the name {n}"));
                }
                self.i += 1; Ok(E { k: K::Name(n), s, e })
            }
            T::Int(v) => { self.i += 1; Ok(E { k: K::Int(v), s, e }) }
            T::Float(v) => { self.i += 1; Ok(E { k: K::Float(v), s, e }) }
            T::Str(_) | T::FStr(_) => {
                // adjacent texts are one text
                let mut parts: Vec<FP> = vec![];
                let mut isf = false;
                let mut end = e;
                while let T::Str(_) | T::FStr(_) = self.kind() {
                    let t = self.tok().clone();
                    end = t.e;
                    match t.t {
                        T::Str(x) => parts.push(FP::Lit(x)),
                        T::FStr(ps) => { isf = true; for p in ps { match p { FPart::Lit(x) => parts.push(FP::Lit(x)), FPart::Hole(a, b) => { let h = self.hole(a, b)?; parts.push(FP::Hole(h)); } } } }
                        _ => unreachable!(),
                    }
                    self.i += 1;
                }
                if !isf { let mut t = String::new(); for p in parts { if let FP::Lit(x) = p { t.push_str(&x); } } return Ok(E { k: K::Str(t), s, e: end }); }
                Ok(E { k: K::FStr(parts), s, e: end })
            }
            T::Op("(") => {
                self.i += 1;
                if self.is_op(")") { self.i += 1; return Ok(E { k: K::Tuple(vec![]), s, e: self.last_e() }); }
                let first = self.expr()?;
                if self.is_op(":=") { self.i += 1; let w = self.expr()?; self.expect_op(")", "')'")?; return Ok(self.bad(first.s, w.e, words::walrus())); }
                if self.is_name("for") { let c = self.comp_tail(first, s)?; self.expect_op(")", "')'")?; let ee = self.last_e(); let _ = c; return Ok(self.bad(s, ee, words::generator())); }
                if self.is_op(",") {
                    let mut v = vec![first];
                    while self.is_op(",") { self.i += 1; if self.is_op(")") { break; } v.push(self.expr()?); }
                    self.expect_op(")", "')'")?;
                    return Ok(E { k: K::Tuple(v), s, e: self.last_e() });
                }
                self.expect_op(")", "')'")?;
                let mut x = first;
                x.s = s; x.e = self.last_e();
                Ok(x)
            }
            T::Op("[") => {
                self.i += 1;
                if self.is_op("]") { self.i += 1; return Ok(E { k: K::List(vec![]), s, e: self.last_e() }); }
                let first = self.expr()?;
                if self.is_name("for") { let c = self.comp_tail(first, s)?; self.expect_op("]", "']'")?; return Ok(E { s, e: self.last_e(), ..c }); }
                let mut v = vec![first];
                while self.is_op(",") { self.i += 1; if self.is_op("]") { break; } v.push(self.expr()?); }
                self.expect_op("]", "']'")?;
                Ok(E { k: K::List(v), s, e: self.last_e() })
            }
            T::Op("{") => {
                self.i += 1;
                if self.is_op("}") { self.i += 1; return Ok(E { k: K::Dict(vec![]), s, e: self.last_e() }); }
                let first = self.expr()?;
                if self.is_op(":") {
                    self.i += 1;
                    let v = self.expr()?;
                    if self.is_name("for") { while !self.is_op("}") && !self.simple_end() { self.i += 1; } self.expect_op("}", "'}'")?; let ee = self.last_e(); return Ok(self.bad(s, ee, words::dict_comp())); }
                    let mut items = vec![(first, v)];
                    while self.is_op(",") {
                        self.i += 1;
                        if self.is_op("}") { break; }
                        let k = self.expr()?; self.expect_op(":", "':'")?; items.push((k, self.expr()?));
                    }
                    self.expect_op("}", "'}'")?;
                    return Ok(E { k: K::Dict(items), s, e: self.last_e() });
                }
                // a set
                while !self.is_op("}") && !self.simple_end() { self.i += 1; }
                self.expect_op("}", "'}'")?;
                let ee = self.last_e();
                Ok(self.bad(s, ee, words::set()))
            }
            T::Op("...") => { self.i += 1; Ok(self.bad(s, e, words::ellipsis())) }
            other => self.err(format!("expected an expression, found {}", desc(&other))),
        }
    }

    fn hole(&mut self, a: usize, b: usize) -> R<E> {
        // a hole is an expression alone: `{x:>5}` and `{x!r}` have a format part
        let (mut d, mut q) = (0i32, None::<char>);
        let hb = &self.src[a..b];
        let mut it = hb.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            match q {
                Some(o) => { if c == '\\' { it.next(); } else if c == o { q = None; } }
                None => match c {
                    '\'' | '"' => q = Some(c), '(' | '[' | '{' => d += 1, ')' | ']' | '}' => d -= 1,
                    ':' if d == 0 => { let (s2, e2) = (a, b); return Ok(self.bad(s2, e2, words::fstring_spec())).map(|x| { let _ = i; x }); }
                    '!' if d == 0 && it.peek().map_or(true, |(_, n)| *n != '=') => { let (s2, e2) = (a, b); return Ok(self.bad(s2, e2, words::fstring_spec())); }
                    _ => {}
                },
            }
        }
        let (toks, _) = lex::lex(self.src, a, b, false)?;
        let mut sub = P { src: self.src, t: toks, i: 0, diags: vec![] };
        let x = sub.exprs()?;
        if !sub.at_end() { let d = desc(sub.kind()); return sub.err(format!("expected '}}', found {d}")); }
        self.diags.append(&mut sub.diags);
        Ok(x)
    }
}

impl K { pub fn is_bad(&self) -> bool { matches!(self, K::Bad) } }

impl<'a> P<'a> { #[allow(dead_code)] fn text(&self, e: &E) -> &str { self.src_of(e.s, e.e) } }

/// an expression written inside a text (a schedule's anchor)
pub fn parse_expr_text(text: &str) -> (Option<E>, Vec<Diag>) {
    let toks = match lex::lex(text, 0, text.len(), false) { Ok((t, _)) => t, Err(d) => return (None, vec![d]) };
    let mut p = P { src: text, t: toks, i: 0, diags: vec![] };
    let r = p.exprs();
    match r {
        Ok(e) => { if !p.at_end() { let d = desc(p.kind()); let x = p.err::<()>(format!("expected end of the expression, found {d}")).unwrap_err(); p.diags.push(x); } (Some(e), p.diags) }
        Err(d) => { p.diags.push(d); (None, p.diags) }
    }
}
