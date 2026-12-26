//! THE STDLIB DRIVERS (#1044, the operator 2026-11-10): `fs` and `proc` for `.c1f`, native, no Python.
//!
//! - Reads are getter built-ins, asked like `sql(...)` (store.rs `request_job`): off the engine's thread, the getter
//!   reads None until the answer lands, so they can't hang the VM. `read(path)` -> text, `listdir(path)` ->
//!   [{name, kind, size, mtime}], `stat(path)` -> {exists, kind, size, mtime}.
//! - Effects are writes the engine runs itself (fields.rs `effect`), off its lock: the HTTP door (`Http.listen`, `Request.*`, http.rs) and the
//!   seat's own store (`Store.run`: bound statements in one transaction, a receipt `{id, status, rc, changes, rows}` on `<verb>_result` / `<verb>_rc`
//!   at the next round). Files, processes, channels, timers, outbound HTTP and other SQL files are not here: each is the graph of a graphlink peer
//!   (fs, os, cron, http, sql) that the seat edits (docs/entity-api.md).
//! - Reach (the operator): everything the VM's OS user can do. Entity scripts and peers never trigger an effect
//!   (fields.rs checks the writer). Per-token scopes are a later release.
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{json, Map, Value as J};

use crate::store::{Poll, Store};

pub const HEAD_CHARS: usize = 4000;     // a receipt's `head` (#956's receipt shape)

/// `~` is the home folder; a relative path is the seat's folder. `.`, `..` and doubled or trailing slashes are folded out by the TEXT of the
/// path (a link is not followed first), so every spelling of one place is one path; `..` above the top of the disk stays at the top.
pub fn resolve(dir: &Path, p: &str) -> PathBuf {
    let joined = if p == "~" { home() } else if let Some(rest) = p.strip_prefix("~/") { home().join(rest.trim_start_matches('/')) } else {
        let q = Path::new(p);
        if q.is_absolute() { q.to_path_buf() } else { dir.join(q) }
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => { if out.file_name().is_some() { out.pop(); } else if !out.has_root() { out.push(".."); } }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
fn home() -> PathBuf { std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default() }

fn mtime(m: &std::fs::Metadata) -> J {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| json!(d.as_secs_f64())).unwrap_or(J::Null)
}
fn kind(m: &std::fs::Metadata) -> &'static str { if m.is_dir() { "dir" } else if m.is_file() { "file" } else { "other" } }

/// The part of a file a ranged `read(path, from, len)` asks for: `from` a byte offset (negative: counted from the end, before the start: the start), `len` a number of bytes (None: to the end).
/// A range past the end is the empty text.
pub type Range = (i64, Option<u64>);

/// The text of a range's bytes: a character the range cut at either end is dropped (never replaced), so a reader that goes on from the end of the lines it took never meets half a character.
fn cut_text(mut b: &[u8]) -> String {
    while let Some((c, rest)) = b.split_first() { if c & 0xC0 == 0x80 { b = rest } else { break } }   // the tail of a character cut at the start
    match std::str::from_utf8(b) {
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned(),   // the head of a character cut at the end
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

fn read_range(p: &Path, (from, len): Range) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p)?;
    let n = f.metadata()?.len();
    let from = if from < 0 { n.saturating_sub(from.unsigned_abs()) } else { (from as u64).min(n) };
    f.seek(SeekFrom::Start(from))?;
    let want = len.map_or(n - from, |l| l.min(n - from));
    let mut buf = Vec::with_capacity(want as usize);
    f.take(want).read_to_end(&mut buf)?;
    Ok(cut_text(&buf))
}

/// A getter's `read` / `listdir` / `stat` (`range`: only for `read`).
pub fn request(st: &Store, asker: &str, f: &str, path: &str, range: Option<Range>) -> Poll {
    let p = resolve(&st.dir, path);
    let key = key(st, f, path, range);
    let f = f.to_string();
    st.request_job(asker, key, false, Box::new(move || -> Result<Vec<J>, String> {
        {
            match f.as_str() {
                "read" => match range { Some(r) => read_range(&p, r), None => std::fs::read_to_string(&p) }.map(|t| vec![J::String(t)]).map_err(|e| format!("read {}: {}", p.display(), e)),
                "listdir" => {
                    let mut out = vec![];
                    for e in std::fs::read_dir(&p).map_err(|e| format!("listdir {}: {}", p.display(), e))? {
                        let e = e.map_err(|e| e.to_string())?;
                        let m = e.metadata().map_err(|e| e.to_string())?;
                        out.push(json!({"name": e.file_name().to_string_lossy(), "kind": kind(&m), "size": m.len(), "mtime": mtime(&m)}));
                    }
                    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                    Ok(vec![J::Array(out)])
                }
                _ => Ok(vec![match std::fs::metadata(&p) {
                    Ok(m) => json!({"exists": true, "kind": kind(&m), "size": m.len(), "mtime": mtime(&m)}),
                    Err(_) => json!({"exists": false}),
                }]),
            }
        }
    }))
}
pub fn key(st: &Store, f: &str, path: &str, range: Option<Range>) -> String {
    let r = range.map(|(from, len)| format!("\u{0}{}\u{0}{}", from, len.map_or(String::new(), |l| l.to_string()))).unwrap_or_default();
    format!("\u{2}{}\u{0}{}{}", f, resolve(&st.dir, path).display(), r)
}

pub(crate) fn receipt(id: &J, rc: i64, head: String, extra: Map<String, J>) -> J {
    let mut m = Map::new();
    m.insert("id".into(), id.clone());
    m.insert("status".into(), json!(if rc == 0 { "ok" } else { "error" }));
    m.insert("rc".into(), json!(rc));
    m.insert("head".into(), json!(head.chars().take(HEAD_CHARS).collect::<String>()));
    // when the receipt was made (epoch seconds): an old receipt is told from a refusal of the run in flight by it
    m.insert("finished".into(), json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)));
    for (k, v) in extra { m.insert(k, v); }
    J::Object(m)
}

/// The driver verbs the engine runs: (class, verb).
pub const VERBS: [(&str, &str); 8] = [("Store", "run"), ("Http", "listen"), ("Request", "respond"), ("Request", "verify"), ("Request", "mint"), ("Request", "stream"), ("Request", "send"), ("Request", "end")];

/// Run one effect (the engine calls this for a write of a driver verb). `props` are the entity's.
pub fn effect(st: &Store, eid: &str, cls: &str, verb: &str, req: &J, props: &Map<String, J>) {
    let id = req.get("id").cloned().unwrap_or(J::Null);
    match (cls, verb) {
        ("Http", "listen") | ("Request", "respond") => {   // the HTTP door (http.rs): a listener, and the answer to a held request
            let (req2, verb2) = (req.clone(), verb.to_string());
            let conn = props.get("conn").and_then(|c| c.as_u64());          // the request entity holds its own connection
            st.effect(eid, verb, Box::new(move |sh, eid| {
                let h = Store::from_shared(sh);
                if verb2 == "listen" { crate::http::listen(&h, eid, &req2) } else { crate::http::respond(&h, &req2, conn) }
            }));
        }
        ("Request", "stream") | ("Request", "send") | ("Request", "end") => {   // the event stream (http.rs): the frame is queued HERE (write order), written by the thread
            let conn = props.get("conn").and_then(|c| c.as_u64());
            let queued = match verb { "stream" => crate::http::stream_open(st, req, conn), v => crate::http::stream_push(st, req, conn, v == "end") };
            st.effect(eid, verb, Box::new(move |sh, _| match queued {
                Ok(n) => crate::http::stream_flush(&Store::from_shared(sh), &id, n),
                Err(rec) => rec,
            }));
        }
        ("Request", "verify") => {                         // a token the request carries: checked with its door's secret
            let (req2, http) = (req.clone(), props.get("http").and_then(|h| h.as_str()).unwrap_or("").to_string());
            st.effect(eid, verb, Box::new(move |sh, _| crate::http::verify(&Store::from_shared(sh), &http, &req2)));
        }
        ("Request", "mint") => {                           // a token for a person, signed with the door's own secret (the page's admin cookie)
            let (req2, http) = (req.clone(), props.get("http").and_then(|h| h.as_str()).unwrap_or("").to_string());
            st.effect(eid, verb, Box::new(move |sh, _| crate::http::mint(&Store::from_shared(sh), &http, &req2)));
        }
        ("Store", "run") => {                   // the store's writes: bound statements in one transaction, a receipt
            let stmts: Vec<(String, Vec<J>)> = match req.get("statements").and_then(|s| s.as_array()) {
                Some(a) => a.iter().map(|x| (x.get("sql").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    x.get("args").and_then(|a| a.as_array()).cloned().unwrap_or_default())).collect(),
                None => vec![(req.get("sql").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    req.get("args").and_then(|a| a.as_array()).cloned().unwrap_or_default())],
            };
            let exec = st.exec_handle();
            st.effect(eid, verb, Box::new(move |_, _| {
                let Some(exec) = exec else { return receipt(&id, 2, "this seat has no store attached".into(), Map::new()) };
                match exec.write(&stmts) {
                    Ok((changes, rows)) => {
                        let mut extra = Map::new();
                        extra.insert("changes".into(), json!(changes));
                        if !rows.is_empty() { extra.insert("rows".into(), J::Array(rows)); }
                        receipt(&id, 0, format!("{changes} row(s)"), extra)
                    }
                    Err(e) => receipt(&id, 2, e, Map::new()),
                }
            }));
        }
        _ => {}
    }
}
