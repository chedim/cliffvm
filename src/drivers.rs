//! THE STDLIB DRIVERS (#1044, the operator 2026-11-10): `fs` and `proc` for `.c1f`, native, no Python.
//!
//! - Reads are getter built-ins, asked like `sql(...)` (store.rs `request_job`): off the engine's thread, the getter
//!   reads None until the answer lands, so they can't hang the VM. `read(path)` -> text, `listdir(path)` ->
//!   [{name, kind, size, mtime}], `stat(path)` -> {exists, kind, size, mtime}.
//! - Effects are writes the engine runs itself (fields.rs `effect`), off its lock, with a receipt on the entity as
//!   `<verb>_result` = {id, status, rc, head, ...} and `<verb>_rc` at the next round:
//!     File:<...>.write  = {id, content, append}     File.move = {id, to}     File.delete = {id}
//!     Command:<...>.run = {id, args}  (the entity's cmd, or the `cmd` in the run value (also stored on the entity): an argument list, or a string run by `sh -c`; cwd;
//!                                     env_from {VAR: ENV_VAR}: secrets named, read here, never stored)
//!     SqlQuery:<...>.run = {id, args, max_rows}  (a prepared statement on a second SQLite file: sqldrv.rs)
//!     SqlQuery:<...>.run = {id, args, max_rows}  (a prepared statement on a second SQLite file, sqldrv.rs; the receipt carries the rows)
//!                                     the run value's optional `stdin` (text) is the child's standard input: written on its own thread, then the pipe is
//!                                     CLOSED (end of input); without it stdin is null. It is part of the request like `args` (journalled with the run write), not a secret channel.
//!     Cron:<...>.arm    = {id, at}    (a timer: at the epoch second `at` the receipt `arm_result` = {id, status, rc, at, fired} lands, once; no `at` (null) disarms;
//!                                     a second arm replaces the first. The host's loop fires it with its own clock (store.rs `fire_due`); the pack `cron.c1f` decides everything else)
//!     Command.stop      = {id}        (kills the running child; its run's receipt says so)
//! - Reach (the operator): everything the VM's OS user can do. Entity scripts and peers never trigger an effect
//!   (fields.rs checks the writer). Per-token scopes are a later release.
//! - A Command run has a time limit, `timeout_s` (the model's estimate of the longest it may run; default the boot fact `command_timeout_s`, 120 s): past it
//!   the child's process group gets SIGTERM, after `KILL_GRACE_MS` SIGKILL, and the receipt is `status: timeout`, `rc: 124`, `killed: true`, `timeout_s`,
//!   with the partial output. `timeout_s` of 0 or less is refused.
//! - As the official libraries: no output cap (a command's whole stdout and stderr are kept;
//!   `head` is the receipt's first lines for a glance).
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{json, Map, Value as J};

use crate::store::{Poll, Store};

/// a Command run that states no `timeout_s` is limited to this many seconds (the boot fact `command_timeout_s` changes it): the operator-delegated
/// sensible default (2026-11-13), the time a model-run command may take unless the model says more
pub const DEFAULT_COMMAND_TIMEOUT_S: f64 = 120.0;
/// what a handed-over secret (`env_from`) becomes where the child printed it
pub const MASK: &str = "***";
/// A handed-over value shorter than this many characters is NOT masked: it is no credential, and replacing every occurrence of a short word
/// would corrupt the child's stream-json. The operator approved 16 (2026-11-13): real keys and tokens are far longer.
pub const MIN_SECRET_CHARS: usize = 16;
/// after the SIGTERM of a timeout the group gets this long to end; then it is killed with SIGKILL (the operator, 2026-11-13)
pub const KILL_GRACE_MS: u64 = 2000;
/// the exit code of a receipt whose run was killed by its timeout (the convention of GNU `timeout`)
pub const TIMEOUT_RC: i64 = 124;

/// Where a chunk may end: the last newline of `held` that no handed-over value spans. A value is one line (an API key), so the last newline is
/// safe; a value that holds a newline is cut only at a newline at least its length before the end of what was read, where it would be whole in `held`
/// (and not at one inside an occurrence of it), so a chunk never ends in the middle of a secret.
fn cut_at(held: &[u8], secrets: &[String]) -> Option<usize> {
    let guard = secrets.iter().filter(|s| s.contains('\n')).map(|s| s.len()).max().unwrap_or(0);
    let mut end = if guard == 0 { held.len() } else { (held.len() + 1).saturating_sub(guard) };
    let inside = |i: usize| secrets.iter().any(|s| { let n = s.as_bytes(); !n.is_empty() && held.windows(n.len()).enumerate().any(|(a, w)| w == n && a <= i && i + 1 < a + n.len()) });
    while let Some(i) = held[..end].iter().rposition(|b| *b == b'\n') {
        if guard == 0 || !inside(i) { return Some(i); }
        end = i;
    }
    None
}

/// the limit of a run in seconds: the run value's `timeout_s`, else the entity's, else the boot fact; a number above 0, else the refusal's words
pub fn timeout_of(st: &Store, req: &J, props: &Map<String, J>) -> Result<f64, String> {
    match req.get("timeout_s").filter(|v| !v.is_null()).or(props.get("timeout_s").filter(|v| !v.is_null())) {
        None => Ok(st.command_timeout()),
        Some(v) => match v.as_f64() {
            Some(n) if n > 0.0 && n.is_finite() => Ok(n),
            _ => Err(format!("refused: timeout_s must be a number above 0 (it was {v}); state your estimate of the longest the command may run, in seconds, and a bigger number for a longer job, e.g. timeout_s: 600")),
        },
    }
}
/// a whole number of seconds is an integer in JSON
pub fn num_json(n: f64) -> J { if n.fract() == 0.0 && n.abs() < 1e15 { json!(n as i64) } else { json!(n) } }

pub const HEAD_CHARS: usize = 4000;     // a receipt's `head` (#956's receipt shape); the full output is kept beside it

/// `~` is the home folder; a relative path is the seat's folder.
pub fn resolve(dir: &Path, p: &str) -> PathBuf {
    if p == "~" { return home(); }
    if let Some(rest) = p.strip_prefix("~/") { return home().join(rest); }
    let q = Path::new(p);
    if q.is_absolute() { q.to_path_buf() } else { dir.join(q) }
}
fn home() -> PathBuf { std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default() }

fn mtime(m: &std::fs::Metadata) -> J {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| json!(d.as_secs_f64())).unwrap_or(J::Null)
}
fn kind(m: &std::fs::Metadata) -> &'static str { if m.is_dir() { "dir" } else if m.is_file() { "file" } else { "other" } }

/// A getter's `read` / `listdir` / `stat`.
pub fn request(st: &Store, asker: &str, f: &str, path: &str) -> Poll {
    let p = resolve(&st.dir, path);
    let key = format!("\u{2}{}\u{0}{}", f, p.display());
    let f = f.to_string();
    st.request_job(asker, key, false, Box::new(move || -> Result<Vec<J>, String> {
        match f.as_str() {
            "read" => std::fs::read_to_string(&p).map(|t| vec![J::String(t)]).map_err(|e| format!("read {}: {}", p.display(), e)),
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
    }))
}
pub fn key(st: &Store, f: &str, path: &str) -> String { format!("\u{2}{}\u{0}{}", f, resolve(&st.dir, path).display()) }

// ---- native search (walk / grep; no shell, no external binary) ---------------------------------------------------------------------------------

/// Directory names the search walk never enters (VCS, build output, deps): searching them is noise and slow.
const SEARCH_SKIP_DIRS: [&str; 10] = [".git", "target", "node_modules", ".venv", "venv", "dist", "build", ".next", ".turbo", "vendor"];

/// A getter's `walk(root, match, max)`: files under `root` whose relative path holds `match` (empty = every file).
/// `grep(root, pattern, max)`: the lines of those files that hold `pattern`. Native, off the engine's thread.
pub fn search(st: &Store, asker: &str, f: &str, a: &[J]) -> Poll {
    let Some(root) = a.first().and_then(J::as_str) else { return Poll::Ready(Err(format!("{f}(root, pattern, max): a root path"))) };
    let root = resolve(&st.dir, root);
    let pat = a.get(1).and_then(J::as_str).unwrap_or("").to_string();
    let max = a.get(2).and_then(J::as_u64).map(|n| n as usize).unwrap_or(200).clamp(1, 2000);
    let key = search_key(st, f, a);
    let f = f.to_string();
    st.request_job(asker, key, false, Box::new(move || scan(&root, &f, &pat, max).map(|rows| vec![J::Array(rows)])))
}

pub fn search_key(st: &Store, f: &str, a: &[J]) -> String {
    let root = a.first().and_then(J::as_str).map(|p| resolve(&st.dir, p).display().to_string()).unwrap_or_default();
    format!("\u{2}{}\u{0}{}\u{0}{}\u{0}{}", f, root, a.get(1).and_then(J::as_str).unwrap_or(""), a.get(2).and_then(J::as_u64).unwrap_or(0))
}

/// The native scan behind `walk`/`grep` (pure, sync: the test calls it directly). Skips hidden and build directories, binary
/// files and files over 4 MB; stops at `max` rows (walk: files, grep: matching lines). Paths are relative to `root`.
pub fn scan(root: &std::path::Path, f: &str, pat: &str, max: usize) -> Result<Vec<J>, String> {
    if !root.is_dir() { return Err(format!("{f}: not a directory: {}", root.display())); }
    let mut out: Vec<J> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    'outer: while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut subdirs = Vec::new();
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if name.starts_with('.') || SEARCH_SKIP_DIRS.contains(&name.as_str()) { continue; }
                subdirs.push(e.path());
                continue;
            }
            if !ft.is_file() { continue; }
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().into_owned();
            if f == "walk" {
                if pat.is_empty() || rel.contains(pat) {
                    let m = e.metadata().ok();
                    out.push(json!({"path": rel, "size": m.as_ref().map(|m| m.len()).unwrap_or(0), "mtime": m.as_ref().map(mtime).unwrap_or(J::Null)}));
                    if out.len() >= max { break 'outer; }
                }
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            if m.len() > 4_000_000 { continue; }
            let Ok(bytes) = std::fs::read(&p) else { continue };
            if bytes.contains(&0) { continue; }                       // a binary file: no lines to grep
            let Ok(text) = std::str::from_utf8(&bytes) else { continue };
            for (i, line) in text.lines().enumerate() {
                if line.contains(pat) {
                    out.push(json!({"path": rel, "line": i + 1, "text": line.chars().take(400).collect::<String>()}));
                    if out.len() >= max { break 'outer; }
                }
            }
        }
        subdirs.sort();
        subdirs.reverse();
        stack.extend(subdirs);
    }
    Ok(out)
}

// ---- native git (read side; argv only, no shell) -----------------------------------------------------------------------------------------------

/// A getter's `git(repo, what, arg)`: `status` (branch + `{xy, path}` entries), `diff` (the text, `arg` a rev/path), `log`
/// (`{hash, subject}`, `arg` the count), `branches` (`{name, sha}`), `worktrees` (`{path, head, branch}`). Runs `git` with argv,
/// never through a shell; the answers are parsed here, off the engine's thread.
pub fn git(st: &Store, asker: &str, a: &[J]) -> Poll {
    let Some(repo) = a.first().and_then(J::as_str) else { return Poll::Ready(Err("git(repo, what, arg): a repository path".into())) };
    let repo = resolve(&st.dir, repo);
    let what = a.get(1).and_then(J::as_str).unwrap_or("status").to_string();
    let arg = a.get(2).cloned().unwrap_or(J::Null);
    let key = git_key(st, a);
    st.request_job(asker, key, false, Box::new(move || git_scan(&repo, &what, &arg).map(|row| vec![row])))
}

pub fn git_key(st: &Store, a: &[J]) -> String {
    let repo = a.first().and_then(J::as_str).map(|p| resolve(&st.dir, p).display().to_string()).unwrap_or_default();
    format!("\u{2}git\u{0}{}\u{0}{}\u{0}{}", repo, a.get(1).and_then(J::as_str).unwrap_or(""), a.get(2).map(|v| v.to_string()).unwrap_or_default())
}

/// The native git read (pure, sync: the test calls it directly). No shell: `git -C <repo> <args>`.
pub fn git_scan(repo: &std::path::Path, what: &str, arg: &J) -> Result<J, String> {
    if !repo.is_dir() { return Err(format!("git: not a directory: {}", repo.display())); }
    let run = |args: &[&str]| -> Result<String, String> {
        let o = std::process::Command::new("git").arg("-C").arg(repo).args(args)
            .stdin(std::process::Stdio::null()).output().map_err(|e| format!("git: {e}"))?;
        if !o.status.success() { return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())); }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    match what {
        "status" => {
            let s = run(&["status", "--porcelain=v1", "-b"])?;
            let mut branch = String::new();
            let mut entries = Vec::new();
            for line in s.lines() {
                if let Some(b) = line.strip_prefix("## ") { branch = b.split("...").next().unwrap_or(b).to_string(); continue; }
                if line.len() < 4 { continue; }
                let (xy, path) = line.split_at(2);
                entries.push(json!({"xy": xy.trim(), "path": path.trim()}));
            }
            Ok(json!({"branch": branch, "entries": entries}))
        }
        "diff" => {
            let extra = arg.as_str().unwrap_or("");
            let mut a = vec!["diff", "--no-color"];
            if !extra.is_empty() { a.push(extra); }
            Ok(J::String(run(&a)?))
        }
        "log" => {
            let n = arg.as_u64().unwrap_or(20).clamp(1, 200).to_string();
            let s = run(&["log", "--format=%h\t%s", "-n", &n])?;
            Ok(J::Array(s.lines().filter(|l| !l.is_empty()).map(|l| {
                let (hash, subject) = l.split_once('\t').unwrap_or((l, ""));
                json!({"hash": hash, "subject": subject})
            }).collect()))
        }
        "branches" => {
            let s = run(&["for-each-ref", "--format=%(refname:short)\t%(objectname:short)", "refs/heads", "refs/remotes"])?;
            Ok(J::Array(s.lines().filter(|l| !l.is_empty()).map(|l| {
                let (name, sha) = l.split_once('\t').unwrap_or((l, ""));
                json!({"name": name, "sha": sha})
            }).collect()))
        }
        "worktrees" => {
            let s = run(&["worktree", "list", "--porcelain"])?;
            let mut out = Vec::new();
            let mut cur = Map::new();
            for line in s.lines().chain(std::iter::once("")) {
                if line.is_empty() {
                    if !cur.is_empty() { out.push(J::Object(std::mem::take(&mut cur))); }
                    continue;
                }
                if let Some(p) = line.strip_prefix("worktree ") { cur.insert("path".into(), json!(p)); }
                else if let Some(h) = line.strip_prefix("HEAD ") { cur.insert("head".into(), json!(h)); }
                else if let Some(b) = line.strip_prefix("branch ") { cur.insert("branch".into(), json!(b.strip_prefix("refs/heads/").unwrap_or(b))); }
            }
            Ok(J::Array(out))
        }
        other => Err(format!("git(repo, what, arg): unknown what {other:?} (status, diff, log, branches, worktrees)")),
    }
}

/// Folders the operating system wipes (a reboot, a battery restart): work done there is lost (the operator, 2026-11-12).
const EPHEMERAL: [&str; 5] = ["/tmp", "/private/tmp", "/var/tmp", "/var/folders", "/private/var/folders"];

/// Is this path one the seat refuses to write or run in? The seat's own data folder is never refused: a throwaway seat
/// (a test, a probe) lives under the OS temp folder.
fn ephemeral(p: &std::path::Path, seat: &std::path::Path) -> bool {
    !p.starts_with(seat) && EPHEMERAL.iter().any(|e| p.starts_with(e))
}

fn ephemeral_why(p: &std::path::Path) -> String {
    format!("refused: {} is under a temporary folder (a reboot or a battery restart wipes it) -- work under the project's \
             .worktrees/<name>, or another folder that survives a reboot", p.display())
}

pub(crate) fn receipt(id: &J, rc: i64, head: String, extra: Map<String, J>) -> J {
    let mut m = Map::new();
    m.insert("id".into(), id.clone());
    m.insert("status".into(), json!(if rc == 0 { "ok" } else { "error" }));
    m.insert("rc".into(), json!(rc));
    m.insert("head".into(), json!(head.chars().take(HEAD_CHARS).collect::<String>()));
    // when the receipt was made (epoch seconds): a Command's `status` tells an old receipt from a refusal of the run in flight by it
    m.insert("finished".into(), json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)));
    for (k, v) in extra { m.insert(k, v); }
    J::Object(m)
}

/// The driver verbs the engine runs: (class, verb).
pub const VERBS: [(&str, &str); 14] = [("Cron", "arm"), ("File", "write"), ("File", "move"), ("File", "delete"), ("Store", "run"), ("Http", "listen"), ("Request", "respond"), ("Request", "verify"), ("Request", "mint"), ("Request", "stream"), ("Request", "send"), ("Request", "end"), ("Fetch", "request"), ("SqlQuery", "run")];

/// Run one effect (the engine calls this for a write of a driver verb). `props` are the entity's.
pub fn effect(st: &Store, eid: &str, cls: &str, verb: &str, req: &J, props: &Map<String, J>) {
    let id = req.get("id").cloned().unwrap_or(J::Null);
    let dir = st.dir.clone();
    let path = props.get("path").and_then(|v| v.as_str()).map(|p| resolve(&dir, p));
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
        ("Fetch", "request") => {                          // outbound http (fetch.rs): the receipt is data; a stream arrives as Chunk entities
            let req2 = req.clone();
            st.effect_limited(eid, verb, Box::new(move |sh, eid| {
                // the same timing a Command's receipt carries (started, finished in epoch seconds; ms), on a refusal too
                let epoch = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                let (t_start, t_clock) = (epoch(), std::time::Instant::now());
                let mut r = crate::fetch::request(&Store::from_shared(sh), eid, &req2);
                let round3 = |x: f64| (x * 1000.0).round() / 1000.0;
                if let Some(m) = r.as_object_mut() {
                    m.insert("started".into(), json!(round3(t_start)));
                    m.insert("finished".into(), json!(round3(epoch())));
                    m.insert("ms".into(), json!(t_clock.elapsed().as_millis() as u64));
                }
                r
            }));
        }
        ("SqlQuery", "run") => {                           // a second SQLite file (sqldrv.rs): the receipt is data, rows included; the source's props come in `props` (fields.rs)
            let (req2, props2, h) = (req.clone(), props.clone(), st.clone_handle());   // the handle keeps the seat's store path (the own-store refusal reads it)
            st.effect_limited(eid, verb, Box::new(move |_, eid| crate::sqldrv::run(&h, eid, &req2, &props2)));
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
        ("Cron", "arm") => {                               // a timer (store.rs `arm_timer`): no effect thread; the host's loop fires it
            st.arm_timer(eid, &id, req.get("at").and_then(|a| a.as_f64()));
        }
        ("File", v) => {
            let Some(path) = path else {
                let id2 = id.clone();
                st.effect_limited(eid, verb, Box::new(move |_, _| receipt(&id2, 2, "a File needs `path`".into(), Map::new())));
                return;
            };
            let to = req.get("to").and_then(|t| t.as_str()).map(|t| resolve(&dir, t));
            if let Some(bad) = [Some(path.clone()), to].into_iter().flatten().find(|p| ephemeral(p, &dir)) {
                let (id2, why) = (id.clone(), ephemeral_why(&bad));
                st.effect_limited(eid, verb, Box::new(move |_, _| receipt(&id2, 2, why.clone(), Map::new())));
                return;
            }
            let req = req.clone();
            let v = v.to_string();
            st.effect_limited(eid, verb, Box::new(move |_, _| {
                let r: Result<String, String> = match v.as_str() {
                    "write" => {
                        let content = req.get("content").map(|c| c.as_str().map(|s| s.to_string()).unwrap_or_else(|| c.to_string())).unwrap_or_default();
                        let append = req.get("append").and_then(|a| a.as_bool()).unwrap_or(false);
                        (|| {
                            if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
                            if append { use std::io::Write; std::fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(content.as_bytes())?; }
                            else { std::fs::write(&path, content.as_bytes())?; }
                            Ok::<_, std::io::Error>(format!("wrote {} bytes to {}", content.len(), path.display()))
                        })().map_err(|e| format!("{}: {}", path.display(), e))
                    }
                    "move" => {
                        let to = req.get("to").and_then(|t| t.as_str()).map(|t| resolve(&dir, t));
                        match to { Some(to) => std::fs::rename(&path, &to).map(|_| format!("moved to {}", to.display())).map_err(|e| e.to_string()), None => Err("move needs `to`".into()) }
                    }
                    _ => {
                        let m = std::fs::metadata(&path);
                        match m { Ok(m) if m.is_dir() => std::fs::remove_dir(&path), _ => std::fs::remove_file(&path) }
                            .map(|_| format!("deleted {}", path.display())).map_err(|e| format!("{}: {}", path.display(), e))
                    }
                };
                match r { Ok(h) => receipt(&id, 0, h, Map::new()), Err(e) => receipt(&id, 1, e, Map::new()) }
            }));
        }
        _ => {}
    }
}
