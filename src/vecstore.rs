//! THE VECTOR STORE (#1143, operator 2026-11-14): the native half of the semantic field. A class a pack declares `MAPPED <Class> f16` keeps its entities' `v` (a list of
//! numbers) here, as one flat f16 matrix per class, not in the entity's row. Plain Rust (the browser engine compiles it; there `v` and `near` say they are not available).
//!
//! CPU only: brute force, a fixed summation order, so one device gives the same answer for the same inputs (stable, which early cutoff needs); another device may differ in the
//! last bits (no promise), and ties break by eid.
//!
//! WHAT `near` DOES. The exact scan: every row of the class is scored (cosine, four lanes in a fixed order) and the `k` best are kept, ties by eid. Its cost grows
//! with the class (about 4,900 rows of 1024 numbers cost one pass over 10 MB per call, and a recall calls it many times).
//!
//! THE INDEX (#1143, opt-in, `vecindex.rs`; the boot facts below are PROPOSALS, not approved, and have no default). Four boot facts together turn it on:
//! `vector_index_from` (a class with at least that many vectors is indexed; below it `near` stays the exact scan, unchanged), `vector_index_m` (the graph degree),
//! `vector_index_ef_build` and `vector_index_ef` (how wide the build and the query search). With none of them the engine does what it did before; with only some it
//! refuses to start (no value is guessed). The index is a hierarchical navigable small-world graph (HNSW) over the class's rows, kept in RAM beside the matrix
//! (the matrix, `c_vectors` and the journal are untouched: a restart rebuilds the graph from the rows as they load). A put inserts, a removal unlinks, so vectors that
//! land one by one and entities that are retired need no rebuild. `near` over an indexed class is APPROXIMATE (it returns the exact best among the candidates the
//! graph reaches, scores computed as the scan computes them; the measured recall is in `tests/vecindex_1143.rs`); it is as deterministic as the scan (a node's level
//! is a hash of its eid, no random numbers). Once built the index stays until the class is empty.
use std::collections::{BTreeMap, HashMap};
pub use crate::vecindex::IndexParams;
use crate::vecindex::{Hnsw, Rows};

/// The compact form of a `v` in flight (a write, a journal line): `{"$f16": "<base64 of the f16 bytes, little endian>"}`.
pub const COMPACT_KEY: &str = "$f16";
/// The only dtype so far (a header change later: `MAPPED Vector <dtype>`).
pub const DTYPE: &str = "f16";
/// The word after the dtype on a MAPPED line that keeps what a RULE writes to the class DERIVED: stored and restored at a restart, never journalled (`MAPPED FieldState f16 derived`).
pub const DERIVED: &str = "derived";

/// f32 -> f16 bits, round to nearest even. None when the value does not fit (infinite, NaN, or beyond 65504).
pub fn f32_to_f16(x: f32) -> Option<u16> {
    if !x.is_finite() { return None; }
    let b = x.to_bits();
    let s = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xff) as i32;
    let m = b & 0x7f_ffff;
    if e == 0 { return Some(s); }                       // an f32 subnormal is far below the f16 range: zero
    let ne = e - 127 + 15;
    if ne >= 31 { return None; }
    if ne <= 0 {
        if ne < -10 { return Some(s); }
        let m = m | 0x80_0000;
        let sh = (14 - ne) as u32;
        let mut h = (m >> sh) as u16;
        let rem = m & ((1 << sh) - 1);
        let half = 1u32 << (sh - 1);
        if rem > half || (rem == half && h & 1 == 1) { h += 1; }
        return Some(s | h);
    }
    let mut h = ((ne as u32) << 10) | (m >> 13);
    let rem = m & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && h & 1 == 1) { h += 1; }
    if h >= 0x7c00 { return None; }                     // rounded up to infinity
    Some(s | h as u16)
}

pub fn f16_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) & 1) as u32;
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        if m == 0 { s << 31 } else {
            let (mut e2, mut m2) = (127 - 15 + 1, m);
            while m2 & 0x400 == 0 { m2 <<= 1; e2 -= 1; }
            (s << 31) | ((e2 as u32) << 23) | ((m2 & 0x3ff) << 13)
        }
    } else if e == 31 { (s << 31) | (0xff << 23) | (m << 13) } else { (s << 31) | (((e + 127 - 15) as u32) << 23) | (m << 13) };
    f32::from_bits(bits)
}

/// A list of numbers -> f16 words. Refuses (with the reason) a non-number, an infinite or too large one, an empty list.
pub fn to_f16(list: &[serde_json::Value]) -> Result<Vec<u16>, String> {
    if list.is_empty() { return Err("an empty list is no vector".into()); }
    let mut out = Vec::with_capacity(list.len());
    for (i, x) in list.iter().enumerate() {
        let f = x.as_f64().ok_or_else(|| format!("item {i} is not a number ({x}): a vector is a flat list of numbers"))?;
        out.push(f32_to_f16(f as f32).ok_or_else(|| format!("item {i} ({f}) does not fit f16 (the range is +-65504)"))?);
    }
    Ok(out)
}

pub fn words_to_bytes(w: &[u16]) -> Vec<u8> { w.iter().flat_map(|x| x.to_le_bytes()).collect() }
pub fn bytes_to_words(b: &[u8]) -> Result<Vec<u16>, String> {
    if b.len() % 2 != 0 || b.is_empty() { return Err("f16 bytes: an even, non-zero length".into()); }
    Ok(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
}

/// The compact object of a vector (what the engine carries and the journal keeps).
pub fn compact_of(words: &[u16]) -> serde_json::Value { serde_json::json!({ COMPACT_KEY: crate::jwt::base64_encode(&words_to_bytes(words)) }) }
/// The f16 words of a compact object (None when the value is not one).
pub fn words_of_compact(v: &serde_json::Value) -> Option<Result<Vec<u16>, String>> {
    let s = v.as_object().filter(|o| o.len() == 1)?.get(COMPACT_KEY)?.as_str()?;
    Some(crate::jwt::base64_decode(s, false).ok_or_else(|| "base64: not valid base64".to_string()).and_then(|b| bytes_to_words(&b)))
}
/// What a stored row and a door read of `v` show instead of the numbers.
pub fn summary(n: usize) -> serde_json::Value { serde_json::json!(format!("[{n} numbers, {DTYPE}]")) }

/// One class's vectors: the f16 matrix (row i = eid i), each row's norm, and the way from an eid to its row. A removal moves the last row into the hole (the matrix stays dense;
/// the order of the rows means nothing: every answer is ordered by score, then eid).
#[derive(Default)]
pub struct ClassVecs {
    pub dim: usize,
    eids: Vec<String>,
    data: Vec<u16>,
    norms: Vec<f32>,
    at: HashMap<String, usize>,
    /// the owner's index numbers (set by the store) and the graph, once the class has `from` vectors; it stays until the class is empty
    want: Option<IndexParams>,
    index: Option<Hnsw>,
}

fn norm_of(row: &[u16]) -> f32 { let mut s = 0f32; for h in row { let v = f16_to_f32(*h); s += v * v; } s.sqrt() }

impl ClassVecs {
    pub fn len(&self) -> usize { self.eids.len() }
    pub fn bytes(&self) -> usize { self.index.as_ref().map_or(0, |x| x.bytes()) + self.data.len() * 2 + self.norms.len() * 4 + self.eids.iter().map(|e| e.len() + 48).sum::<usize>() }
    pub fn row(&self, eid: &str) -> Option<&[u16]> { self.at.get(eid).map(|i| &self.data[i * self.dim..(i + 1) * self.dim]) }
    fn put(&mut self, eid: &str, words: &[u16]) {
        let n = norm_of(words);
        match self.at.get(eid) {
            Some(&i) if self.index.is_none() => { self.data[i * self.dim..(i + 1) * self.dim].copy_from_slice(words); self.norms[i] = n; }
            Some(_) => { let dim = self.dim; self.remove(eid); self.dim = dim; self.put(eid, words); }   // an indexed row that changes leaves the graph and comes back
            None => {
                self.at.insert(eid.to_string(), self.eids.len()); self.eids.push(eid.to_string()); self.data.extend_from_slice(words); self.norms.push(n);
                self.index_last();
            }
        }
    }
    /// The class has the index numbers: link the last row, or build the graph from all the rows once the class has `from` of them.
    fn index_last(&mut self) {
        let Some(p) = self.want else { return };
        if self.index.is_none() && self.eids.len() >= p.from { self.build(); return; }
        let i = self.eids.len() - 1;
        if let Some(ix) = self.index.as_mut() { ix.insert(&Rows { data: &self.data, norms: &self.norms, dim: self.dim }, i, &self.eids[i]); }
    }
    fn build(&mut self) {
        let Some(p) = self.want else { return };
        let mut ix = Hnsw::new(p);
        for i in 0..self.eids.len() { ix.insert(&Rows { data: &self.data, norms: &self.norms, dim: self.dim }, i, &self.eids[i]); }
        self.index = Some(ix);
    }
    pub fn indexed(&self) -> bool { self.index.is_some() }
    fn remove(&mut self, eid: &str) -> bool {
        let Some(&i) = self.at.get(eid) else { return false };
        if let Some(ix) = self.index.as_mut() { ix.remove(&Rows { data: &self.data, norms: &self.norms, dim: self.dim }, i); }
        self.at.remove(eid);
        let last = self.eids.len() - 1;
        if i != last {
            let (a, b) = (i * self.dim, last * self.dim);
            self.data.copy_within(b..b + self.dim, a);
            self.eids.swap(i, last);
            self.norms.swap(i, last);
            self.at.insert(self.eids[i].clone(), i);
        }
        self.eids.pop(); self.norms.pop(); self.data.truncate(last * self.dim);
        if self.eids.is_empty() { self.dim = 0; self.index = None; }   // the last vector left: the class forgets its dimension (the next first vector fixes it again)
        true
    }
    /// The `k` nearest by cosine, best first, ties by eid. `q` has this class's dimension and a non-zero norm (the caller checks). An indexed class reads the graph's candidates
    /// (approximate: `tests/vecindex_1143.rs` measures it), any other class scans every row (`near_exact`).
    pub fn near(&self, q: &[f32], k: usize) -> Vec<(String, f32)> {
        let Some(ix) = &self.index else { return self.near_exact(q, k) };
        let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        let rows = Rows { data: &self.data, norms: &self.norms, dim: self.dim };
        let mut scored: Vec<(f32, usize)> = ix.search(&rows, q, qn, k).into_iter().map(|i| (crate::vecindex::dot(&self.data[i * self.dim..(i + 1) * self.dim], q) / (self.norms[i].max(1e-12) * qn), i)).collect();
        self.best(&mut scored, k)
    }
    /// The exact scan of every row (what `near` was before the index, and still is for a class without one).
    pub fn near_exact(&self, q: &[f32], k: usize) -> Vec<(String, f32)> {
        let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        let mut scored: Vec<(f32, usize)> = Vec::with_capacity(self.eids.len());
        for (i, row) in self.data.chunks_exact(self.dim).enumerate() {
            scored.push((crate::vecindex::dot(row, q) / (self.norms[i].max(1e-12) * qn), i));   // four lanes in a fixed order: the same inputs give the same bits on one device
        }
        self.best(&mut scored, k)
    }
    fn best(&self, scored: &mut Vec<(f32, usize)>, k: usize) -> Vec<(String, f32)> {
        let by = |a: &(f32, usize), b: &(f32, usize)| b.0.total_cmp(&a.0).then_with(|| self.eids[a.1].cmp(&self.eids[b.1]));
        let k = k.min(scored.len());
        if k < scored.len() { scored.select_nth_unstable_by(k - 1, by); scored.truncate(k); }
        scored.sort_by(by);
        scored.iter().map(|(s, i)| (self.eids[*i].clone(), *s)).collect()
    }
}

#[derive(Default)]
pub struct VecStores { pub classes: BTreeMap<String, ClassVecs>, index: Option<IndexParams> }

impl VecStores {
    /// The owner's index numbers (None: no index, the exact scan everywhere). A class that already has `from` vectors gets its graph now.
    pub fn set_index(&mut self, p: Option<IndexParams>) -> Result<(), String> {
        if let Some(p) = &p { p.check()?; }
        self.index = p;
        for c in self.classes.values_mut() { c.want = p; c.index = None; if let Some(p) = p { if c.eids.len() >= p.from { c.build(); } } }
        Ok(())
    }
    pub fn class(&self, cls: &str) -> Option<&ClassVecs> { self.classes.get(cls) }
    pub fn dim(&self, cls: &str) -> Option<usize> { self.classes.get(cls).map(|c| c.dim).filter(|d| *d > 0) }
    pub fn get(&self, cls: &str, eid: &str) -> Option<&[u16]> { self.classes.get(cls)?.row(eid) }
    /// Store `words` as `eid`'s vector. The first vector of a class fixes its dimension; another length is refused.
    pub fn put(&mut self, cls: &str, eid: &str, words: &[u16]) -> Result<(), String> {
        let want = self.index;
        let c = self.classes.entry(cls.to_string()).or_insert_with(|| ClassVecs { want, ..Default::default() });
        if c.dim == 0 { c.dim = words.len(); }
        if words.len() != c.dim { return Err(format!("{eid}.v has {} numbers but the vectors of {cls} have {} (the first vector written fixes the dimension)", words.len(), c.dim)); }
        c.put(eid, words);
        Ok(())
    }
    /// Remove an entity's vector wherever it is (its class is the eid's; a removal of an unknown eid does nothing). -> whether one was removed.
    pub fn remove(&mut self, cls: &str, eid: &str) -> bool { self.classes.get_mut(cls).map_or(false, |c| c.remove(eid)) }
    /// A retired entity and its colon-path children (`A:1` and `A:1:x`, not `A:10`): their vectors leave, loaded or not. -> how many.
    pub fn remove_tree(&mut self, cls: &str, eid: &str) -> usize {
        let Some(c) = self.classes.get_mut(cls) else { return 0 };
        let below = format!("{eid}:");
        let gone: Vec<String> = c.at.keys().filter(|k| *k == eid || k.starts_with(&below)).cloned().collect();
        for g in &gone { c.remove(g); }
        gone.len()
    }
    pub fn bytes(&self) -> usize { self.classes.values().map(|c| c.bytes()).sum() }
}
