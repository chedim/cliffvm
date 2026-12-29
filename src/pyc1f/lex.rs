//! The Python lexer of the subset (docs/python-c1f.md): names, numbers, texts (f-strings keep their holes), operators, and the layout
//! (NEWLINE, INDENT, DEDENT). A token carries its byte span in the model's text, so a refusal names its line and column.
use super::Diag;

#[derive(Clone, Debug, PartialEq)]
pub enum FPart { Lit(String), /** the hole's source span */ Hole(usize, usize) }

#[derive(Clone, Debug, PartialEq)]
pub enum T { Name(String), Int(i64), Float(f64), Str(String), FStr(Vec<FPart>), Op(&'static str), Newline, Indent, Dedent, End }

#[derive(Clone, Debug)]
pub struct Tok { pub t: T, pub s: usize, pub e: usize }

/// A line comment of its own: (1-based line, the text after `#` and one space).
pub type Comment = (usize, String);

pub fn line_col(src: &str, at: usize) -> (usize, usize) {
    let at = at.min(src.len());
    let before = &src[..at];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

pub fn diag(src: &str, s: usize, e: usize, why: String) -> Diag {
    let (line, col) = line_col(src, s);
    let w = &src[s.min(src.len())..e.min(src.len()).max(s.min(src.len()))];
    let w = w.lines().next().unwrap_or("").trim_end();
    Diag { line, col, written: w.to_string(), why }
}

const OPS3: [&str; 5] = ["**=", "//=", ">>=", "<<=", "..."];
const OPS2: [&str; 21] = ["**", "//", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "->", ":=", "<<", ">>", "&=", "|=", "^=", "@=", "<>", "=="];
const OPS1: [&str; 23] = ["+", "-", "*", "/", "%", "@", "(", ")", "[", "]", "{", "}", ":", ",", ".", ";", "=", "<", ">", "~", "&", "|", "^"];

fn op_of(s: &str) -> Option<&'static str> { OPS3.iter().chain(OPS2.iter()).chain(OPS1.iter()).find(|o| **o == s).copied() }

fn name_start(c: char) -> bool { c.is_alphabetic() || c == '_' }
fn name_char(c: char) -> bool { c.is_alphanumeric() || c == '_' }

fn not_python(src: &str, s: usize, e: usize, what: &str) -> Diag { diag(src, s, e, format!("not valid Python: {what}.")) }

/// Lex `src[from..to]`; the spans are in the coordinates of `src`. `top`: the layout tokens and the comments are wanted (a module); an f-string hole is not.
pub fn lex(src: &str, from: usize, to: usize, top: bool) -> Result<(Vec<Tok>, Vec<Comment>), Diag> {
    let b = src.as_bytes();
    let mut i = from;
    let mut out: Vec<Tok> = vec![];
    let mut comments: Vec<Comment> = vec![];
    let mut indents: Vec<usize> = vec![0];
    let mut depth = 0i32;
    let mut at_line_start = top;
    while i < to {
        if at_line_start && depth == 0 {
            // the indentation of a line; a blank or comment-only line has none
            let st = i;
            let mut col = 0usize;
            while i < to && (b[i] == b' ' || b[i] == b'\t') {
                if b[i] == b'\t' { return Err(not_python(src, i, i + 1, "a tab in the indentation; indent with spaces")); }
                col += 1; i += 1;
            }
            if i >= to { break; }
            if b[i] == b'\n' || b[i] == b'\r' { i += 1; continue; }
            if b[i] == b'#' {
                let ls = i + 1;
                let mut le = ls;
                while le < to && b[le] != b'\n' { le += 1; }
                let txt = src[ls..le].trim_end_matches('\r');
                comments.push((line_col(src, st).0, txt.strip_prefix(' ').unwrap_or(txt).to_string()));
                i = if le < to { le + 1 } else { to };
                continue;
            }
            let cur = *indents.last().unwrap();
            if col > cur { indents.push(col); out.push(Tok { t: T::Indent, s: st, e: i }); }
            else if col < cur {
                while *indents.last().unwrap() > col { indents.pop(); out.push(Tok { t: T::Dedent, s: st, e: i }); }
                if *indents.last().unwrap() != col { return Err(not_python(src, st, i, "the indentation does not match an outer level")); }
            }
            at_line_start = false;
        }
        let c = src[i..].chars().next().unwrap();
        if c == '\n' { i += 1; if depth == 0 { if top && !matches!(out.last().map(|t| &t.t), Some(T::Newline) | None) { out.push(Tok { t: T::Newline, s: i - 1, e: i }); } at_line_start = top; } continue; }
        if c == '\r' || c == ' ' || c == '\t' { i += 1; continue; }
        if c == '\\' && b.get(i + 1) == Some(&b'\n') { i += 2; continue; }
        if c == '\\' && b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') { i += 3; continue; }
        if c == '#' { while i < to && b[i] != b'\n' { i += 1; } continue; }
        // a text, with its prefix
        let mut j = i;
        while j < to && j - i < 3 && (b[j] as char).is_ascii_alphabetic() { j += 1; }
        let pre = src[i..j].to_ascii_lowercase();
        if j < to && (b[j] == b'\'' || b[j] == b'"') && matches!(pre.as_str(), "" | "r" | "f" | "u" | "fr" | "rf" | "b" | "br" | "rb") {
            if pre.contains('b') { return Err(diag(src, i, j + 1, "bytes are not available. A text is 'abc'.".into())); }
            let raw = pre.contains('r');
            let isf = pre.contains('f');
            let q = b[j] as char;
            let triple = src[j..].starts_with(&q.to_string().repeat(3)) && j + 3 <= to;
            let ql = if triple { 3 } else { 1 };
            let body_start = j + ql;
            let mut k = body_start;
            let mut buf = String::new();
            let mut parts: Vec<FPart> = vec![];
            loop {
                if k >= to { return Err(not_python(src, i, to.min(i + 20), "an unterminated text")); }
                let ch = src[k..].chars().next().unwrap();
                if ch == q && (!triple || src[k..].starts_with(&q.to_string().repeat(3))) { k += ql; break; }
                if ch == '\n' && !triple { return Err(not_python(src, i, k, "a newline in a text")); }
                if ch == '\\' && !raw {
                    let n = src[k + 1..].chars().next();
                    let Some(n) = n else { return Err(not_python(src, i, k, "an unterminated text")); };
                    k += 1 + n.len_utf8();
                    match n {
                        '\n' => {}
                        '\\' => buf.push('\\'), '\'' => buf.push('\''), '"' => buf.push('"'),
                        'n' => buf.push('\n'), 't' => buf.push('\t'), 'r' => buf.push('\r'), '0' => buf.push('\0'),
                        'a' => buf.push('\x07'), 'b' => buf.push('\x08'), 'f' => buf.push('\x0c'), 'v' => buf.push('\x0b'),
                        'x' | 'u' | 'U' => {
                            let w = match n { 'x' => 2, 'u' => 4, _ => 8 };
                            let hex = src.get(k..k + w).unwrap_or("");
                            match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) { Some(x) => { buf.push(x); k += w; } None => return Err(not_python(src, k - 2, k, "a bad escape in a text")) }
                        }
                        other => { buf.push('\\'); buf.push(other); }
                    }
                    continue;
                }
                if isf && ch == '{' {
                    if src[k + 1..].starts_with('{') { buf.push('{'); k += 2; continue; }
                    // a hole: up to the matching `}`, brackets and texts inside it skipped
                    let hs = k + 1;
                    let (mut d, mut h, mut qq) = (0i32, hs, None::<char>);
                    loop {
                        if h >= to { return Err(not_python(src, k, to.min(k + 20), "a hole of an f-string is not closed")); }
                        let hc = src[h..].chars().next().unwrap();
                        match qq {
                            Some(o) => { if hc == '\\' { h += 1; } else if hc == o { qq = None; } }
                            None => match hc { '\'' | '"' => qq = Some(hc), '(' | '[' | '{' => d += 1, ')' | ']' => d -= 1, '}' => { if d == 0 { break; } d -= 1; } _ => {} },
                        }
                        h += hc.len_utf8();
                    }
                    if !buf.is_empty() { parts.push(FPart::Lit(std::mem::take(&mut buf))); }
                    parts.push(FPart::Hole(hs, h));
                    k = h + 1;
                    continue;
                }
                if isf && ch == '}' { if src[k + 1..].starts_with('}') { buf.push('}'); k += 2; continue; } return Err(not_python(src, k, k + 1, "a single } in an f-string")); }
                buf.push(ch);
                k += ch.len_utf8();
            }
            if isf { if !buf.is_empty() { parts.push(FPart::Lit(buf)); } out.push(Tok { t: T::FStr(parts), s: i, e: k }); }
            else { out.push(Tok { t: T::Str(buf), s: i, e: k }); }
            i = k;
            continue;
        }
        if name_start(c) {
            let st = i;
            while i < to { let d = src[i..].chars().next().unwrap(); if name_char(d) { i += d.len_utf8(); } else { break; } }
            out.push(Tok { t: T::Name(src[st..i].to_string()), s: st, e: i });
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && b.get(i + 1).map_or(false, |x| x.is_ascii_digit())) {
            let st = i;
            let mut float = false;
            while i < to && (b[i].is_ascii_digit() || b[i] == b'_') { i += 1; }
            if i < to && b[i] == b'.' { float = true; i += 1; while i < to && b[i].is_ascii_digit() { i += 1; } }
            if i < to && (b[i] == b'e' || b[i] == b'E') {
                let save = i;
                i += 1;
                if i < to && (b[i] == b'+' || b[i] == b'-') { i += 1; }
                if i < to && b[i].is_ascii_digit() { float = true; while i < to && b[i].is_ascii_digit() { i += 1; } } else { i = save; }
            }
            if i < to && (name_char(src[i..].chars().next().unwrap())) { return Err(not_python(src, st, i + 1, "a bad number")); }
            let txt: String = src[st..i].chars().filter(|x| *x != '_').collect();
            if float { out.push(Tok { t: T::Float(txt.parse().map_err(|_| not_python(src, st, i, "a bad number"))?), s: st, e: i }); }
            else { out.push(Tok { t: T::Int(txt.parse().map_err(|_| not_python(src, st, i, "an integer too large"))?), s: st, e: i }); }
            continue;
        }
        let rest = &src[i..to];
        let mut found = None;
        for n in [3usize, 2, 1] { if rest.len() >= n && rest.is_char_boundary(n) { if let Some(o) = op_of(&rest[..n]) { found = Some(o); break; } } }
        let Some(o) = found else { return Err(not_python(src, i, i + c.len_utf8(), &format!("unexpected '{c}'"))) };
        match o { "(" | "[" | "{" => depth += 1, ")" | "]" | "}" => depth -= 1, _ => {} }
        out.push(Tok { t: T::Op(o), s: i, e: i + o.len() });
        i += o.len();
    }
    if top {
        if !matches!(out.last().map(|t| &t.t), Some(T::Newline) | None) { out.push(Tok { t: T::Newline, s: to, e: to }); }
        while indents.len() > 1 { indents.pop(); out.push(Tok { t: T::Dedent, s: to, e: to }); }
    }
    out.push(Tok { t: T::End, s: to, e: to });
    Ok((out, comments))
}
