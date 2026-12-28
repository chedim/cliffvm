//! The Python / c1f transpiler (docs/python-c1f.md, #1143). Not built yet: the signatures the tests call.
use crate::syntax;

/// One refusal: where it is in the model's Python, what was written, and why the engine cannot take it (with the rewrite that works).
#[derive(Debug, Clone, PartialEq)]
pub struct Diag { pub line: usize, pub col: usize, pub written: String, pub why: String }

/// What the transpiler derives for the model: the `PACK` and `IMPORT` lines.
#[derive(Debug, Clone, Default)]
pub struct Options { pub pack: Option<String>, pub version: String, pub imports: Vec<(String, u32)> }

/// The c1f text, and for each of its lines the line of the Python it came from (0 for a derived line).
#[derive(Debug, Clone, PartialEq)]
pub struct Out { pub c1f: String, pub lines: Vec<usize> }

pub fn python_to_c1f(_src: &str, _opt: &Options) -> Result<Out, Vec<Diag>> { Err(vec![Diag { line: 0, col: 0, written: String::new(), why: "not built".into() }]) }
pub fn c1f_to_python(_src: &str) -> Result<String, String> { let _ = syntax::parse_full(_src)?; Err("not built".into()) }
pub fn render(d: &Diag) -> String { format!("line {}, col {}: `{}`: {}", d.line, d.col, d.written, d.why) }
pub fn engine_error(msg: &str, _lines: &[usize]) -> String { msg.to_string() }
