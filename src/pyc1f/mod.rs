//! The Python / c1f transpiler (docs/python-c1f.md, #1143): what the model is shown is c1f as Python (`show`), what it writes is Python made c1f (`emit`).
mod emit;
mod lex;
mod parse;
mod show;
mod words;

pub use emit::is_entity_literal;

/// One refusal: where it is in the model's Python, what was written, and why the engine cannot take it (with the rewrite that works).
#[derive(Debug, Clone, PartialEq)]
pub struct Diag { pub line: usize, pub col: usize, pub written: String, pub why: String }

/// What the host tells the transpiler: the `PACK` and `IMPORT` lines of the model's text, the names of the functions the host registers besides the engine's own, and the names of the properties of the classes the model's class extends (`known`: `None` = `self.<name>` is not checked).
#[derive(Debug, Clone, Default)]
pub struct Options<'a> { pub pack: Option<String>, pub version: String, pub imports: Vec<(String, u32)>, pub functions: Vec<String>, pub known: Option<Vec<String>>, pub exists: Option<Exists<'a>>, pub class_exists: Option<ClassExists<'a>> }

/// The host's answer to "is there an entity with this id" (None: an id is not checked): a text that is an id followed by `.<name>` is a property written inside the id only when the whole text is no entity and the id before the dot is one (`Setting:chat.name` is an entity: its key has a dot).
#[derive(Clone, Copy)]
pub struct Exists<'a>(pub &'a dyn Fn(&str) -> bool);
impl std::fmt::Debug for Exists<'_> { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Exists") } }

/// The host's answer to "is there a class with this name" (None: a class is not checked): an id with no namespace whose class does not exist names no entity, now or later.
#[derive(Clone, Copy)]
pub struct ClassExists<'a>(pub &'a dyn Fn(&str) -> bool);
impl std::fmt::Debug for ClassExists<'_> { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("ClassExists") } }

/// The c1f text, and for each of its lines the line of the Python it came from (0 for a derived line).
#[derive(Debug, Clone, PartialEq)]
pub struct Out { pub c1f: String, pub lines: Vec<usize> }

/// A pack shown as Python, and the expressions the printer carried as c1f text (none for the packs of the seat except where the page lists them).
#[derive(Debug, Clone)]
pub struct Shown { pub python: String, pub hatched: Vec<String> }

pub fn render(d: &Diag) -> String { format!("line {}, col {}: `{}`: {}", d.line, d.col, d.written, d.why) }

pub fn python_to_c1f(src: &str, opt: &Options) -> Result<Out, Vec<Diag>> {
    let (module, mut diags) = parse::parse_module(src);
    let Some(m) = module else { return Err(diags) };
    let mut em = emit::Em { src, diags: vec![], out: vec![], m: &m, functions: &opt.functions, known: opt.known.as_deref(), exists: opt.exists.map(|e| e.0), class_exists: opt.class_exists.map(|e| e.0), own: vec![], ids: vec![], used: vec![] };
    em.module(opt);
    diags.append(&mut em.diags);
    if !diags.is_empty() { diags.sort_by_key(|d| (d.line, d.col)); return Err(diags); }
    let mut c1f = String::new();
    let mut lines = vec![];
    for (t, l) in em.out { c1f.push_str(&t); c1f.push('\n'); lines.push(l); }
    Ok(Out { c1f, lines })
}

pub fn c1f_to_python(src: &str) -> Result<String, String> { show::show(src).map(|s| s.python) }
pub fn show(src: &str) -> Result<Shown, String> { show::show(src) }

/// An engine refusal of the c1f made from the model's Python, with each `line N` of the c1f as the line of the Python it came from.
pub fn engine_error(msg: &str, lines: &[usize]) -> String {
    let mut out = String::new();
    let mut rest = msg;
    while let Some(i) = rest.find("line ") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 5..];
        let n: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        match n.parse::<usize>().ok().and_then(|k| lines.get(k.wrapping_sub(1))).copied() {
            Some(py) if py > 0 => { out.push_str(&format!("line {py}")); }
            _ => { out.push_str("line "); out.push_str(&n); }
        }
        rest = &after[n.len()..];
    }
    out.push_str(rest);
    out
}
