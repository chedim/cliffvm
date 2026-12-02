//! A PERSISTENT POOL of worker threads for the getters evaluated ahead (docs/waves.md, 5e). The threads are started once and sleep on a condition variable between batches, so a batch costs a wake-up, not a thread start and join.
//! `run(n, f)` runs `f` on `n` threads (the caller among them) and returns when all of them have finished it; `f` may borrow from the caller's stack because of that wait.
use std::sync::{Arc, Condvar, Mutex};

struct Job { f: *const (dyn Fn() + Sync), left: usize }
// SAFETY: `f` points at a closure that is `Sync` and that `run` keeps alive until every worker that took the job is done with it.
unsafe impl Send for Job {}

struct Shared { job: Mutex<(u64, Option<Job>, usize)>, wake: Condvar, done: Condvar }   // (generation, the job, workers still inside it)

pub struct Pool { shared: Arc<Shared>, workers: usize }

impl Pool {
    pub fn new(workers: usize) -> Pool {
        let shared = Arc::new(Shared { job: Mutex::new((0, None, 0)), wake: Condvar::new(), done: Condvar::new() });
        for i in 0..workers {
            let s = shared.clone();
            std::thread::Builder::new().name(format!("cliffvm-getter-{i}")).spawn(move || worker(s)).expect("getter pool thread");
        }
        Pool { shared, workers }
    }
    pub fn workers(&self) -> usize { self.workers }
    /// Run `f` on the calling thread and on up to `extra` pool threads; return when all have returned.
    pub fn run(&self, extra: usize, f: &(dyn Fn() + Sync)) {
        let extra = extra.min(self.workers);
        if extra == 0 { f(); return; }
        // SAFETY: the lifetime is erased; this function does not return (not even by a panic of `f` on this thread) before `inside` is 0 again.
        let fp: *const (dyn Fn() + Sync) = unsafe { std::mem::transmute::<&(dyn Fn() + Sync), &'static (dyn Fn() + Sync)>(f) };
        { let mut g = self.shared.job.lock().unwrap_or_else(|x| x.into_inner()); g.0 += 1; g.1 = Some(Job { f: fp, left: extra }); g.2 += extra; }
        for _ in 0..extra { self.shared.wake.notify_one(); }
        let mine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f()));
        let mut g = self.shared.job.lock().unwrap_or_else(|x| x.into_inner());
        let untaken = g.1.as_ref().map_or(0, |j| j.left);   // slots no worker took (the work was done before it woke): nobody may start the job now, and none is waited for
        g.1 = None;
        g.2 -= untaken;
        while g.2 > 0 { g = self.shared.done.wait(g).unwrap_or_else(|x| x.into_inner()); }
        drop(g);
        if let Err(p) = mine { std::panic::resume_unwind(p); }
    }
}

fn worker(s: Arc<Shared>) {
    let mut seen = 0u64;
    loop {
        let fp = {
            let mut g = s.job.lock().unwrap_or_else(|x| x.into_inner());
            loop {
                let gen = g.0;
                if gen != seen { if let Some(j) = g.1.as_mut() { if j.left > 0 { j.left -= 1; seen = gen; break j.f; } } }
                g = s.wake.wait(g).unwrap_or_else(|x| x.into_inner());
            }
        };
        // SAFETY: see `Job`; `run` waits for `g.2` to reach 0 before the closure goes away.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*fp)() }));
        let mut g = s.job.lock().unwrap_or_else(|x| x.into_inner());
        g.2 -= 1;
        if g.2 == 0 { s.done.notify_all(); }
    }
}
