//! CHANNELS (#1143, operator 2026-11-30): a `Channel` is a long-lived PORT to a program, the sibling of `Command` (one program per write).
//!     Channel:<...>.open  = {id, cmd, cwd}   starts the program ONCE (`cmd`: an argument list, or a text run by `sh -c`; else the entity's `cmd`; `cwd` and `env_from` as a Command's)
//!     Channel:<...>.send  = {id, text, until, quiet_ms, timeout_s, raw}   writes `text` + a newline (none when `raw`) to its input; the receipt is what it said since the last receipt
//!     Channel:<...>.read  = {id, until, quiet_ms, timeout_s}   the same collection with nothing written: what the program said on its own
//!     Channel:<...>.close = {id}             ends the input, then the program (SIGTERM, SIGKILL after the grace); the receipt carries what was left
//! A collection returns when the output holds `until`, or (with no `until`) the program was quiet for `quiet_ms`, or `timeout_s` passed (status `timeout`: what there is comes back and the channel stays
//! open), or the program exited (status `exited`, with its `rc`; the channel is then closed). stdout and stderr are kept apart. The program keeps its own state: a shell keeps its directory and variables.
//! Receipts land as `<verb>_result` on the entity like every driver's. Channels end with the seat (their input closes; `close_all` at a clean exit) and nothing re-runs on a replay.
//! THRESHOLDS, all FLAGGED for the operator: 8 open at once, 4096 KB of unread output, 400 ms quiet, 30 s timeout, 500 ms close grace.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value as J};

use crate::drivers::{receipt, resolve, MASK, MIN_SECRET_CHARS};

/// how many channels may be open at once (the boot fact `channel_max_open`)
pub const DEFAULT_MAX_OPEN: usize = 8;
/// how much unread output a channel keeps, in KB (the boot fact `channel_buffer_kb`): past it the oldest is dropped and the receipt says how much
pub const DEFAULT_BUFFER_KB: usize = 4096;
pub const DEFAULT_QUIET_MS: u64 = 400;
pub const DEFAULT_TIMEOUT_S: f64 = 30.0;
const CLOSE_GRACE_MS: u64 = 500;

static MAX_OPEN: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_OPEN);
static BUFFER_KB: AtomicUsize = AtomicUsize::new(DEFAULT_BUFFER_KB);

/// The boot facts `channel_max_open` and `channel_buffer_kb` (0 keeps the default).
pub fn set_limits(max_open: usize, buffer_kb: usize) {
    MAX_OPEN.store(if max_open == 0 { DEFAULT_MAX_OPEN } else { max_open }, Ordering::Relaxed);
    BUFFER_KB.store(if buffer_kb == 0 { DEFAULT_BUFFER_KB } else { buffer_kb }, Ordering::Relaxed);
}

struct Buf { out: Vec<u8>, err: Vec<u8>, dropped: u64, last_at: Instant, exited: Option<i64> }
struct Chan { stdin: Mutex<Option<std::process::ChildStdin>>, buf: Mutex<Buf>, cv: Condvar, pid: i32, send_lock: Mutex<()>, secrets: Vec<String> }

fn registry() -> &'static Mutex<HashMap<String, Arc<Chan>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<Chan>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

/// The channel of an entity, if one is registered.
fn find(eid: &str) -> Option<Arc<Chan>> { lock(registry()).get(eid).cloned() }
fn forget(eid: &str, ch: &Arc<Chan>) { let mut r = lock(registry()); if r.get(eid).map_or(false, |c| Arc::ptr_eq(c, ch)) { r.remove(eid); } }

fn text_of(bytes: Vec<u8>, secrets: &[String]) -> String {
    let t = String::from_utf8_lossy(&bytes).into_owned();
    secrets.iter().fold(t, |t, s| t.replace(s.as_str(), MASK))
}

fn reader(mut src: impl Read + Send + 'static, ch: Arc<Chan>, is_err: bool) {
    std::thread::Builder::new().name("membrane-channel-read".into()).spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match src.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut b = lock(&ch.buf);
                    if is_err { b.err.extend_from_slice(&chunk[..n]); } else { b.out.extend_from_slice(&chunk[..n]); }
                    // the unread output is capped: the oldest goes first, and the receipt says how much
                    let cap = BUFFER_KB.load(Ordering::Relaxed) * 1024;
                    while b.out.len() + b.err.len() > cap {
                        let drop_out = b.out.len() >= b.err.len();
                        let v = if drop_out { &mut b.out } else { &mut b.err };
                        let n = (v.len() / 2).max(1).min(v.len());
                        v.drain(..n);
                        b.dropped += n as u64;
                    }
                    b.last_at = Instant::now();
                    ch.cv.notify_all();
                }
            }
        }
    }).expect("a thread for a channel's output");
}

fn signal_group(pid: i32, sig: i32) { unsafe { libc::kill(-pid, sig); } }

fn err(id: &J, rc: i64, why: String) -> J { receipt(id, rc, why, Map::new()) }

fn open(eid: &str, req: &J, props: &Map<String, J>, dir: &std::path::Path) -> J {
    let id = req.get("id").cloned().unwrap_or(J::Null);
    if let Some(ch) = find(eid) {
        if lock(&ch.buf).exited.is_none() { return err(&id, 2, format!("{eid} is already open (pid {}): send to it, or close it first", ch.pid)); }
        forget(eid, &ch);
    }
    if lock(registry()).len() >= MAX_OPEN.load(Ordering::Relaxed) {
        return err(&id, 2, format!("too many channels are open ({}): close one first", MAX_OPEN.load(Ordering::Relaxed)));
    }
    let cmd = req.get("cmd").filter(|c| !c.is_null()).or(props.get("cmd")).cloned().unwrap_or(J::Null);
    let mut c = match &cmd {
        J::Array(a) if !a.is_empty() => { let mut c = std::process::Command::new(a[0].as_str().unwrap_or_default()); for x in &a[1..] { c.arg(x.as_str().map(|s| s.to_string()).unwrap_or_else(|| x.to_string())); } c }
        J::String(s) if !s.trim().is_empty() => { let mut c = std::process::Command::new("sh"); c.arg("-c").arg(s).arg("sh"); c }
        _ => return err(&id, 2, "a channel needs `cmd` (an argument list, or a string for sh -c), in the open write or on the entity".into()),
    };
    let cwd = req.get("cwd").or(props.get("cwd")).and_then(|v| v.as_str()).map(|p| resolve(dir, p)).unwrap_or_else(|| dir.to_path_buf());
    let mut secrets: Vec<String> = Vec::new();
    if let Some(o) = props.get("env_from").and_then(|v| v.as_object()) {
        for (k, var) in o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s))) {
            match std::env::var(var) { Ok(v) => { if v.chars().count() >= MIN_SECRET_CHARS { secrets.push(v.clone()); } c.env(k, v); } Err(_) => return err(&id, 2, format!("environment variable {var} is not set (for {k})")) }
        }
    }
    c.current_dir(&cwd).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    std::os::unix::process::CommandExt::process_group(&mut c, 0);   // the program leads its own group: a close ends the whole tree
    let mut child = match c.spawn() { Ok(ch) => ch, Err(e) => return err(&id, 127, format!("{e}")) };
    let pid = child.id() as i32;
    let ch = Arc::new(Chan { stdin: Mutex::new(child.stdin.take()), buf: Mutex::new(Buf { out: vec![], err: vec![], dropped: 0, last_at: Instant::now(), exited: None }), cv: Condvar::new(), pid, send_lock: Mutex::new(()), secrets });
    if let Some(o) = child.stdout.take() { reader(o, ch.clone(), false); }
    if let Some(e) = child.stderr.take() { reader(e, ch.clone(), true); }
    let waiter = ch.clone();
    std::thread::Builder::new().name("membrane-channel-wait".into()).spawn(move || {
        let rc = match child.wait() { Ok(s) => s.code().map(|c| c as i64).unwrap_or_else(|| { use std::os::unix::process::ExitStatusExt; 128 + s.signal().unwrap_or(0) as i64 }), Err(_) => -1 };
        // the readers may still hold the last bytes: give them a moment before the exit is told
        std::thread::sleep(Duration::from_millis(30));
        let mut b = lock(&waiter.buf);
        b.exited = Some(rc);
        b.last_at = Instant::now();
        waiter.cv.notify_all();
    }).expect("a thread for a channel's exit");
    lock(registry()).insert(eid.to_string(), ch);
    let mut extra = Map::new();
    extra.insert("pid".into(), json!(pid));
    receipt(&id, 0, "opened".into(), extra)
}

/// Collect what the program said: write first when `text` is given, then wait for `until`, quiet, the timeout or the program's exit.
fn collect(eid: &str, req: &J, write: bool) -> J {
    let id = req.get("id").cloned().unwrap_or(J::Null);
    let Some(ch) = find(eid) else { return err(&id, 2, format!("no channel is open on {eid}: write `open` first")) };
    let _one_at_a_time = lock(&ch.send_lock);
    let t0 = Instant::now();
    if write {
        let Some(text) = req.get("text").and_then(|t| t.as_str()) else { return err(&id, 2, "send needs `text`".into()) };
        let raw = req.get("raw").and_then(|r| r.as_bool()).unwrap_or(false);
        let mut line = text.to_string();
        if !raw && !line.ends_with('\n') { line.push('\n'); }
        let sent = { let mut g = lock(&ch.stdin); match g.as_mut() { Some(w) => w.write_all(line.as_bytes()).and_then(|_| w.flush()).is_ok(), None => false } };
        if !sent && lock(&ch.buf).exited.is_none() { return err(&id, 2, format!("{eid} no longer takes input: close it and write `open` again")); }
    }
    let until = req.get("until").and_then(|u| u.as_str()).filter(|u| !u.is_empty()).map(|u| u.to_string());
    let quiet = Duration::from_millis(req.get("quiet_ms").and_then(|q| q.as_u64()).unwrap_or(DEFAULT_QUIET_MS));
    let timeout = Duration::from_secs_f64(req.get("timeout_s").and_then(|t| t.as_f64()).filter(|t| *t > 0.0).unwrap_or(DEFAULT_TIMEOUT_S));
    let (mut matched, mut timed_out) = (false, false);
    let mut b = lock(&ch.buf);
    loop {
        if let Some(u) = &until {
            let so = String::from_utf8_lossy(&b.out); let se = String::from_utf8_lossy(&b.err);
            if so.contains(u.as_str()) || se.contains(u.as_str()) { matched = true; break; }
        }
        if b.exited.is_some() { break; }
        let now = Instant::now();
        if now.duration_since(t0) >= timeout { timed_out = true; break; }
        let quiet_at = b.last_at.max(t0) + quiet;
        if until.is_none() && now >= quiet_at { break; }
        let mut wait = timeout - now.duration_since(t0);
        if until.is_none() { wait = wait.min(quiet_at - now); }
        b = ch.cv.wait_timeout(b, wait.max(Duration::from_millis(1))).unwrap_or_else(|e| e.into_inner()).0;
    }
    let (out, errb, dropped, exited) = (std::mem::take(&mut b.out), std::mem::take(&mut b.err), std::mem::take(&mut b.dropped), b.exited);
    drop(b);
    let (ob, eb) = (out.len(), errb.len());
    let (so, se) = (text_of(out, &ch.secrets), text_of(errb, &ch.secrets));
    let mut extra = Map::new();
    extra.insert("stdout".into(), json!(so.clone()));
    extra.insert("stderr".into(), json!(se));
    extra.insert("stdout_bytes".into(), json!(ob));
    extra.insert("stderr_bytes".into(), json!(eb));
    extra.insert("matched".into(), json!(matched));
    extra.insert("ms".into(), json!(t0.elapsed().as_millis() as u64));
    if dropped > 0 { extra.insert("dropped_bytes".into(), json!(dropped)); }
    let rc = match exited {
        Some(rc) => { extra.insert("status".into(), json!("exited")); forget(eid, &ch); rc }
        None => { if timed_out { extra.insert("status".into(), json!("timeout")); } 0 }
    };
    let _ = rc;
    let mut r = receipt(&id, if exited.is_some() { exited.unwrap_or(0) } else { 0 }, so, extra);
    if let (Some(o), Some(rc)) = (r.as_object_mut(), exited) { o.insert("rc".into(), json!(rc)); }
    r
}

fn close(eid: &str, req: &J) -> J {
    let id = req.get("id").cloned().unwrap_or(J::Null);
    let Some(ch) = find(eid) else { return err(&id, 1, format!("no channel is open on {eid}")) };
    let t0 = Instant::now();
    drop(lock(&ch.stdin).take());   // the end of its input: a program that reads its input ends by itself
    let grace = Duration::from_millis(CLOSE_GRACE_MS);
    let wait_exit = |ch: &Arc<Chan>, limit: Duration| -> bool {
        let end = Instant::now() + limit;
        let mut b = lock(&ch.buf);
        while b.exited.is_none() { let now = Instant::now(); if now >= end { break; } b = ch.cv.wait_timeout(b, end - now).unwrap_or_else(|e| e.into_inner()).0; }
        b.exited.is_some()
    };
    let mut killed = false;
    if !wait_exit(&ch, grace) {
        killed = true;
        signal_group(ch.pid, libc::SIGTERM);
        if !wait_exit(&ch, grace) { signal_group(ch.pid, libc::SIGKILL); wait_exit(&ch, Duration::from_millis(2000)); }
    }
    let mut b = lock(&ch.buf);
    let (out, errb, dropped, exited) = (std::mem::take(&mut b.out), std::mem::take(&mut b.err), std::mem::take(&mut b.dropped), b.exited);
    drop(b);
    forget(eid, &ch);
    let (ob, eb) = (out.len(), errb.len());
    let so = text_of(out, &ch.secrets);
    let mut extra = Map::new();
    extra.insert("stdout".into(), json!(so.clone()));
    extra.insert("stderr".into(), json!(text_of(errb, &ch.secrets)));
    extra.insert("stdout_bytes".into(), json!(ob));
    extra.insert("stderr_bytes".into(), json!(eb));
    extra.insert("killed".into(), json!(killed));
    extra.insert("exit_rc".into(), json!(exited));
    extra.insert("ms".into(), json!(t0.elapsed().as_millis() as u64));
    if dropped > 0 { extra.insert("dropped_bytes".into(), json!(dropped)); }
    receipt(&id, 0, so, extra)
}

/// Run one channel verb (the effect of a write of `open`, `send`, `read` or `close`): the receipt is the value.
pub fn run(eid: &str, verb: &str, req: &J, props: &Map<String, J>, dir: &std::path::Path) -> J {
    match verb {
        "open" => open(eid, req, props, dir),
        "send" => collect(eid, req, true),
        "read" => collect(eid, req, false),
        "close" => close(eid, req),
        _ => err(&req.get("id").cloned().unwrap_or(J::Null), 2, format!("{verb} is not a channel verb")),
    }
}

/// End every open channel (a clean exit of the seat): the programs must not outlive it.
pub fn close_all() {
    let all: Vec<Arc<Chan>> = lock(registry()).drain().map(|(_, c)| c).collect();
    for ch in &all { drop(lock(&ch.stdin).take()); signal_group(ch.pid, libc::SIGTERM); }
    std::thread::sleep(Duration::from_millis(100));
    for ch in &all { if lock(&ch.buf).exited.is_none() { signal_group(ch.pid, libc::SIGKILL); } }
}
