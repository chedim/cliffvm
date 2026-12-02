//! A FAST HASHER for the engine's entity maps (#1143, Memo 2026-11-29: SipHash was 5% of the samples of a boot). `core.docs`, `Fields::deps` and `Fields::reads` are keyed by entity ids (and (id, property) pairs) the engine
//! made itself, thousands of lookups a round; the standard hasher is built to resist a key chosen by an attacker, which these keys are not. This is the multiply-and-rotate hash of rustc (FxHash), 8 bytes at a time.
//! A map of these keys is `Map<K, V>`; build one with `Map::default()`.
use std::hash::{BuildHasherDefault, Hasher};

const K: u64 = 0x517c_c1b7_2722_0a95;

#[derive(Default, Clone, Copy)]
pub struct Fx(u64);
impl Fx {
    #[inline] fn add(&mut self, w: u64) { self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(K); }
}
impl Hasher for Fx {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut b = bytes;
        while b.len() >= 8 { self.add(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])); b = &b[8..]; }
        if b.len() >= 4 { self.add(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64); b = &b[4..]; }
        for &x in b { self.add(x as u64); }
    }
    #[inline] fn write_u8(&mut self, i: u8) { self.add(i as u64); }
    #[inline] fn write_u32(&mut self, i: u32) { self.add(i as u64); }
    #[inline] fn write_u64(&mut self, i: u64) { self.add(i); }
    #[inline] fn write_usize(&mut self, i: usize) { self.add(i as u64); }
    /// The low bits of a multiply are the weakest: a table indexes by them, so they are mixed with the high ones.
    #[inline] fn finish(&self) -> u64 { self.0 ^ (self.0 >> 32) }
}

pub type FxBuild = BuildHasherDefault<Fx>;
pub type Map<K, V> = std::collections::HashMap<K, V, FxBuild>;

/// A value behind a lock that reads like the `RefCell` it replaces: `borrow()` and `borrow_mut()` both lock (a poisoned lock is used as it is: the engine never unwinds with a guard held on purpose). A `Core` is read by several threads at once
/// (docs/waves.md, 5e); the reads that used to write a `RefCell` (the set of entities a read wanted, the caches) write one of these.
pub struct Locked<T>(std::sync::Mutex<T>);
impl<T: Default> Default for Locked<T> { fn default() -> Self { Locked(std::sync::Mutex::new(T::default())) } }
impl<T> Locked<T> {
    pub fn new(t: T) -> Self { Locked(std::sync::Mutex::new(t)) }
    #[inline] pub fn borrow(&self) -> std::sync::MutexGuard<'_, T> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }
    #[inline] pub fn borrow_mut(&self) -> std::sync::MutexGuard<'_, T> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }
}
