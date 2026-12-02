//! A counting global allocator (#1143), a diagnostic behind the cargo feature `alloc-stats`: OFF by default, and then this module is not compiled at all.
//! It wraps the system allocator and counts, with three relaxed atomics, the bytes live now, the peak of live bytes and the total ever allocated.
//! Live bytes against the process's RSS tells retained data (live grows with RSS) from the allocator holding freed pages (live small, RSS large).
//! `bin/cliffvm.rs` installs it and starts `report`, one line to stderr per second: `alloc-stats t=<epoch s> live=<bytes> peak=<bytes> total=<bytes> allocs=<n>`.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};

pub struct Counting;
/// THE COUNTERS ARE SHARDED PER THREAD (docs/waves.md, 5e: with getters evaluated on several threads, four atomic read-modify-writes on shared cache lines in EVERY allocation made a 4-thread boot cost 3.4 times the CPU
/// of the serial one). A thread adds to its own shard, a cache line of its own; `snapshot` sums the shards. A block freed on another thread than the one that made it takes bytes from that thread's shard, so a shard may be
/// negative; only the sum means anything.
const SHARDS: usize = 64;
#[repr(align(64))]
struct Shard { live: AtomicI64, total: AtomicU64, allocs: AtomicU64 }
#[allow(clippy::declare_interior_mutable_const)]
const SHARD0: Shard = Shard { live: AtomicI64::new(0), total: AtomicU64::new(0), allocs: AtomicU64::new(0) };
static COUNTS: [Shard; SHARDS] = [SHARD0; SHARDS];
static PEAK: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicUsize = AtomicUsize::new(0);
thread_local! { static MINE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) }; }

#[inline]
fn shard() -> &'static Shard {
    let i = MINE.with(|c| { let v = c.get(); if v != usize::MAX { v } else { let n = NEXT.fetch_add(1, Relaxed) % SHARDS; c.set(n); n } });
    &COUNTS[i]
}
#[inline]
fn grow(n: u64) { let s = shard(); s.live.fetch_add(n as i64, Relaxed); s.total.fetch_add(n, Relaxed); s.allocs.fetch_add(1, Relaxed); }
#[inline]
fn shrink(n: u64) { shard().live.fetch_sub(n as i64, Relaxed); }

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { let p = System.alloc(l); if !p.is_null() { grow(l.size() as u64); } p }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { let p = System.alloc_zeroed(l); if !p.is_null() { grow(l.size() as u64); } p }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { System.dealloc(p, l); shrink(l.size() as u64); }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = System.realloc(p, l, new);
        if !q.is_null() { shrink(l.size() as u64); grow(new as u64); }
        q
    }
}

/// (live, peak, total, allocation count)
pub fn snapshot() -> (u64, u64, u64, u64) {
    let (mut live, mut total, mut allocs) = (0i64, 0u64, 0u64);
    for s in COUNTS.iter() { live += s.live.load(Relaxed); total += s.total.load(Relaxed); allocs += s.allocs.load(Relaxed); }
    let live = live.max(0) as u64;
    let peak = PEAK.fetch_max(live, Relaxed).max(live);   // the peak is the largest sum seen at a snapshot (one a second in the diagnostic, one per memory-policy pass)
    (live, peak, total, allocs)
}

/// The live bytes, only when this allocator IS the process's (it has counted something): a process that does not install it (the tests of the library) reads none, not 0.
pub fn live_if_counting() -> Option<u64> { let (live, _, _, allocs) = snapshot(); (allocs > 0).then_some(live) }

/// The one-line report `snapshot` prints.
pub fn line() -> String {
    let (live, peak, total, allocs) = snapshot();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    format!("alloc-stats t={t:.1} live={live} peak={peak} total={total} allocs={allocs}")
}

/// A thread that prints `line()` to stderr every second.
pub fn report() { std::thread::spawn(|| loop { eprintln!("{}", line()); std::thread::sleep(std::time::Duration::from_secs(1)); }); }

/// The size of a JSON value in bytes, counted without allocating (a string's length, a number as 8, the keys of an object): an estimate of its heap.
pub fn jsize(v: &serde_json::Value) -> u64 {
    use serde_json::Value as J;
    match v {
        J::String(s) => s.len() as u64 + 24,
        J::Array(a) => 24 + a.iter().map(|x| jsize(x) + 32).sum::<u64>(),
        J::Object(m) => 48 + m.iter().map(|(k, x)| k.len() as u64 + 24 + jsize(x) + 32).sum::<u64>(),
        _ => 32,
    }
}

/// One named size of a structure: (name, entries, bytes).
pub type Size = (String, u64, u64);
