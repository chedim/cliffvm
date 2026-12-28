//! The round trip of docs/python-c1f.md over the packs the seat ships: c1f -> Python -> c1f, every pack of `membrane/packs` and `membrane/apps`
//! (the folder `MEMBRANE_PACKS`, default `../membrane/membrane`) parsed before and after and compared field by field. An expression is compared as the
//! engine reads it (`expr::parse`: the syntax tree), an entity literal and a `${'<same text>'}` read being the same read.
use cliffvm::expr;
use cliffvm::syntax::{self, Pack, APPLY, CTOR, END, FOR, KILL, LET, SUPER};
use cliffvm::fields::{OnSet, LLM_CALL};

fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let mut es: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).collect();
    es.sort();
    for p in es { if p.is_dir() { files(&p, out); } else if p.extension().map_or(false, |x| x == "c1f") { out.push(p); } }
}

/// `Dyn(Const(Str("A:b")))` is `Ent([Lit("A:b")])`: the same read written two ways
fn canon_debug(mut s: String) -> String {
    while let Some(i) = s.find("Dyn(Const(Str(\"")  {
        let rest = &s[i + 15..];
        let Some(j) = rest.find("\"))") else { break };
        let text = rest[..j].to_string();
        let lit = text.contains(':') && text.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':') && !text.starts_with(':') && !text.ends_with(':') && !text.contains(":::");
        if !lit { s.replace_range(i..i + 15, "DynConst(\""); continue; }
        s.replace_range(i..i + 15 + j + 3, &format!("Ent([Lit(\"{text}\")])"));
    }
    s
}
fn ex(t: &str) -> String { match expr::parse(t) { Ok(n) => canon_debug(format!("{n:?}")), Err(_) => format!("RAW<{t}>") } }
fn blk(t: &str) -> String { match expr::parse_block(t) { Ok(n) => canon_debug(format!("{n:?}")), Err(_) => format!("RAWBLOCK<{t}>") } }
fn ctor(t: &str) -> String { match expr::parse_ctor(t) { Ok(n) => canon_debug(format!("{n:?}")), Err(_) => format!("RAW<{t}>") } }

fn writes(ws: &[(String, String, String)]) -> Vec<String> {
    ws.iter().map(|(t, f, v)| {
        if t == FOR { format!("FOR {f} {}", ex(v)) } else if t == END { "END".into() } else if t == LET { format!("LET {f} {}", ex(v)) }
        else if t == APPLY { format!("APPLY {f} {}", ex(v)) } else if t == SUPER { "SUPER".into() } else if t == LLM_CALL { format!("LLM {}", ex(v)) }
        else if f == CTOR { format!("CTOR {} {}", ex(t), ctor(v)) } else if f == KILL { format!("KILL {} {}", ex(t), ex(v)) }
        else { format!("{} .{} {}", ex(t), f, ex(v)) }
    }).collect()
}
fn setter(s: &OnSet) -> String {
    format!("{}.{}[{}] {} w{}a{}l{} when={} {:?} els={:?} doc={:?} sched={:?}", s.cls, s.prop, s.key, s.name, s.on_write as u8, s.on_append as u8, s.on_load as u8,
        ex(&s.when), writes(&s.writes), s.els.iter().map(|(c, w)| (ex(c), writes(w))).collect::<Vec<_>>(), s.doc, s.sched)
}
/// one list per class, in the order of the pack within a class (the grouping by class is the page's: a class block holds all its definitions)
fn by_class(mut v: Vec<(String, String)>) -> Vec<String> { v.sort_by(|a, b| a.0.cmp(&b.0)); v.into_iter().map(|x| x.1).collect() }

fn canon(p: &Pack) -> Vec<String> {
    let mut o = vec![format!("name {:?} {} imports {:?} ns {:?} exports {:?} virtuals {:?} residents {:?} mapped {:?} verbs {:?}", p.name, p.version, p.imports, p.ns, p.exports, p.virtuals, p.residents, p.mapped, p.verbs)];
    o.extend(by_class(p.props.iter().map(|x| (x.cls.clone(), format!("PROP {}.{}: {}", x.cls, x.prop, x.ty.name()))).collect()));
    o.extend(by_class(p.getters.iter().map(|g| (g.cls.clone(), format!("GET {}.{} lazy={} cached={} doc={:?} sched={:?} parts={:?}", g.cls, g.prop, g.lazy, g.cached, g.doc, g.sched,
        g.parts.iter().map(|(w, e)| (w.as_deref().map(ex), blk(e))).collect::<Vec<_>>()))).collect()));
    o.extend(by_class(p.setters.iter().map(|s| (s.cls.clone(), setter(s))).collect()));
    o
}

#[test]
fn every_shipped_pack_makes_the_round_trip() {
    let root = std::path::PathBuf::from(std::env::var("MEMBRANE_PACKS").unwrap_or_else(|_| "../membrane/membrane".into()));
    if !root.exists() {
        assert!(std::env::var("MEMBRANE_PACKS").is_err(), "MEMBRANE_PACKS={root:?} does not exist");
        eprintln!("pyc1f corpus: {root:?} is not here (set MEMBRANE_PACKS): not run");
        return;
    }
    let mut fs = vec![];
    files(&root, &mut fs);
    assert!(fs.len() > 90, "the shipped packs: {} files", fs.len());
    // the host's own functions (a peer's walk, grep, ...): every lowercase name the packs call
    let mut functions: Vec<String> = vec![];
    for f in &fs { let s = std::fs::read_to_string(f).unwrap(); let b = s.as_bytes(); let mut i = 0; while i < b.len() { if b[i] == b'(' && i > 0 && (b[i - 1].is_ascii_lowercase() || b[i - 1] == b'_') { let mut j = i; while j > 0 && (b[j - 1].is_ascii_alphanumeric() || b[j - 1] == b'_') { j -= 1; } if j == 0 || b[j - 1] != b'.' { let n = s[j..i].to_string(); if !functions.contains(&n) { functions.push(n); } } } i += 1; } }
    // the known names: every name that appears in the packs (many shipped properties are stored ones, written by another pack or the door, that no getter, setter or PROP line declares), so the
    // round trip tests the structure and never a name; what the check refuses is tested in pyc1f_1143.rs
    let mut known: Vec<String> = vec![];
    for f in &fs { let s = std::fs::read_to_string(f).unwrap(); let mut w = String::new(); for c in s.chars().chain(std::iter::once(' ')) { if c.is_alphanumeric() || c == '_' || c == '-' { w.push(c); } else { if !w.is_empty() { known.push(std::mem::take(&mut w)); } } } }
    known.sort(); known.dedup();
    let opts = cliffvm::pyc1f::Options { functions, known: Some(known), ..Default::default() };
    let (mut ok, mut bad, mut classes, mut defs) = (0, vec![], 0usize, 0usize);
    for f in &fs {
        let src = std::fs::read_to_string(f).unwrap();
        let name = f.strip_prefix(&root).unwrap().display().to_string();
        let a = match syntax::parse_full(&src) { Ok(p) => p, Err(e) => { bad.push(format!("{name}: the original does not parse: {e}")); continue } };
        let py = match cliffvm::pyc1f::c1f_to_python(&src) { Ok(p) => p, Err(e) => { bad.push(format!("{name}: to Python: {e}")); continue } };
        let back = match cliffvm::pyc1f::python_to_c1f(&py, &opts) {
            Ok(o) => o, Err(d) => { bad.push(format!("{name}: back: {}", d.iter().take(3).map(cliffvm::pyc1f::render).collect::<Vec<_>>().join(" | "))); continue }
        };
        let b = match syntax::parse_full(&back.c1f) { Ok(p) => p, Err(e) => { bad.push(format!("{name}: the engine refused the c1f made from the Python: {e}")); continue } };
        let (ca, cb) = (canon(&a), canon(&b));
        if ca == cb { ok += 1; classes += a.classes().len(); defs += a.getters.len() + a.setters.len(); }
        else {
            let i = ca.iter().zip(&cb).position(|(x, y)| x != y).unwrap_or(ca.len().min(cb.len()));
            bad.push(format!("{name}: differs at item {i}:\n   was {}\n   now {}", ca.get(i).map(|s| s.chars().take(300).collect::<String>()).unwrap_or_default(), cb.get(i).map(|s| s.chars().take(300).collect::<String>()).unwrap_or_default()));
        }
    }
    eprintln!("pyc1f corpus: {} files, {ok} round trip ({classes} classes, {defs} getters and setters), {} do not", fs.len(), bad.len());
    for b in &bad { eprintln!("  {b}"); }
    assert!(bad.is_empty(), "{} of {} packs do not round trip", bad.len(), fs.len());
}
