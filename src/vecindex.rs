//! THE VECTOR INDEX (#1143): a hierarchical navigable small-world graph (HNSW, Malkov and Yashunin 2016) over the rows of one `ClassVecs`, so `near` reads a few
//! thousand rows instead of all of them. Plain Rust, no dependency, CPU only. The graph holds NODE NUMBERS = ROW NUMBERS of the matrix and nothing else (the vectors stay
//! in the matrix once; the graph is about `m0 * 4` bytes a vector). Every number it takes (`IndexParams`) is the owner's: the engine has no default.
//!
//! Deterministic: a node's level is a hash of its eid, the search order is by distance then row number, no random number is drawn.
//! Dynamic: `insert` links a new row; `remove` unlinks one, reconnects its neighbours among themselves and renumbers the row that the matrix moves into the hole.
//! A link into a removed row from a node that the removed one did not link back to is not found and not repaired: it is skipped when read (a row number past the end) or
//! leads to the row that took the number (a harmless extra edge). The tests measure the recall after removals and updates.
use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

const NONE: u32 = u32::MAX;

/// The owner's numbers (boot facts; PROPOSALS until approved, there is no default). `from`: a class with at least that many vectors is indexed. `m`: the links a node
/// keeps above the ground level (the ground level keeps `2 m`). `ef_build`: the candidates a build step looks at. `ef`: the candidates a query looks at (and never fewer than `k`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexParams { pub from: usize, pub m: usize, pub ef_build: usize, pub ef: usize }

impl IndexParams {
    pub const FACTS: [&'static str; 4] = ["vector_index_from", "vector_index_m", "vector_index_ef_build", "vector_index_ef"];
    /// From the boot facts: none -> off; all four -> on; some -> an error (a number is never guessed).
    pub fn from_facts(get: impl Fn(&str) -> Option<u64>) -> Result<Option<IndexParams>, String> {
        let v: Vec<Option<u64>> = Self::FACTS.iter().map(|f| get(f)).collect();
        if v.iter().all(|x| x.is_none()) { return Ok(None); }
        if let Some(i) = v.iter().position(|x| x.is_none()) { return Err(format!("the vector index takes all four boot facts or none ({}): `{}` is missing", Self::FACTS.join(", "), Self::FACTS[i])); }
        let p = IndexParams { from: v[0].unwrap() as usize, m: v[1].unwrap() as usize, ef_build: v[2].unwrap() as usize, ef: v[3].unwrap() as usize };
        p.check()?;
        Ok(Some(p))
    }
    pub fn check(&self) -> Result<(), String> {
        if self.from < 1 { return Err("vector_index_from: 1 or more".into()); }
        if self.m < 2 { return Err("vector_index_m: 2 or more".into()); }
        if self.ef_build < self.m { return Err("vector_index_ef_build: at least vector_index_m".into()); }
        if self.ef < 1 { return Err("vector_index_ef: 1 or more".into()); }
        Ok(())
    }
}

/// f16 -> f32 for a FINITE half (the store refuses any other): the same value as `vecstore::f16_to_f32`, with no branch, so a loop over a row compiles to vector code.
#[inline(always)]
pub fn f16_finite(h: u16) -> f32 {
    let m = f32::from_bits(((h as u32) & 0x7fff) << 13) * f32::from_bits(0x7780_0000);   // x 2^112: the exponent bias moves, a subnormal half becomes a normal float
    f32::from_bits(m.to_bits() | (((h as u32) & 0x8000) << 16))
}

/// The dot product of a row and a query, four lanes in a fixed order (the same sum, bit for bit, as the exact scan).
#[inline]
pub fn dot(row: &[u16], q: &[f32]) -> f32 {
    let mut lane = [0f32; 4];
    let (rc, qc) = (row.chunks_exact(4), q.chunks_exact(4));
    let (rt, qt) = (rc.remainder(), qc.remainder());
    for (c, h) in rc.zip(qc) { for j in 0..4 { lane[j] += f16_finite(c[j]) * h[j]; } }
    for j in 0..rt.len() { lane[j] += f16_finite(rt[j]) * qt[j]; }
    (lane[0] + lane[1]) + (lane[2] + lane[3])
}

/// The matrix the graph reads (row `i` = node `i`).
pub struct Rows<'a> { pub data: &'a [u16], pub norms: &'a [f32], pub dim: usize }
impl Rows<'_> {
    fn row(&self, i: usize) -> &[u16] { &self.data[i * self.dim..(i + 1) * self.dim] }
    fn len(&self) -> usize { self.norms.len() }
    /// 1 - cosine of row `i` and the query.
    fn dist(&self, i: usize, q: &[f32], qn: f32) -> f32 { 1.0 - dot(self.row(i), q) / (self.norms[i].max(1e-12) * qn) }
    fn decode(&self, i: usize) -> (Vec<f32>, f32) { (self.row(i).iter().map(|h| f16_finite(*h)).collect(), self.norms[i]) }
}

#[derive(Clone, Copy, PartialEq)]
struct Cand(f32, u32);
impl Eq for Cand {}
impl Ord for Cand { fn cmp(&self, o: &Self) -> Ordering { self.0.total_cmp(&o.0).then(self.1.cmp(&o.1)) } }
impl PartialOrd for Cand { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }

pub struct Hnsw {
    p: IndexParams,
    /// the ground level's links: node `i` has `2 m` slots from `i * 2 m`, filled from the front, `NONE` after
    l0: Vec<u32>,
    /// the links of the levels above ground: node `i` has `m` slots per level (empty for a node of level 0)
    up: Vec<Vec<u32>>,
    level: Vec<u8>,
    entry: Option<u32>,
}

fn level_of(eid: &str, m: usize) -> u8 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in eid.bytes() { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    h ^= h >> 30; h = h.wrapping_mul(0xbf58476d1ce4e5b9); h ^= h >> 27; h = h.wrapping_mul(0x94d049bb133111eb); h ^= h >> 31;
    let u = ((h >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
    ((-u.ln() / (m as f64).ln()).floor() as usize).min(30) as u8
}

impl Hnsw {
    pub fn new(p: IndexParams) -> Hnsw { Hnsw { p, l0: vec![], up: vec![], level: vec![], entry: None } }
    pub fn len(&self) -> usize { self.level.len() }
    pub fn bytes(&self) -> usize { self.l0.len() * 4 + self.up.iter().map(|u| u.len() * 4 + 24).sum::<usize>() + self.level.len() }
    fn m0(&self) -> usize { 2 * self.p.m }
    fn width(&self, l: usize) -> usize { if l == 0 { self.m0() } else { self.p.m } }
    fn list(&self, n: usize, l: usize) -> &[u32] {
        let w = self.width(l);
        let s = if l == 0 { &self.l0[n * w..(n + 1) * w] } else { &self.up[n][(l - 1) * w..l * w] };
        &s[..s.iter().position(|x| *x == NONE).unwrap_or(w)]
    }
    fn set_list(&mut self, n: usize, l: usize, ids: &[u32]) {
        let w = self.width(l);
        let s = if l == 0 { &mut self.l0[n * w..(n + 1) * w] } else { &mut self.up[n][(l - 1) * w..l * w] };
        s[..ids.len()].copy_from_slice(ids);
        s[ids.len()..].fill(NONE);
    }

    /// The best `ef` rows of one level from the entry points, nearest first. A link to a row that no longer exists is skipped.
    fn search_layer(&self, rows: &Rows, q: &[f32], qn: f32, entries: &[u32], ef: usize, l: usize) -> Vec<Cand> {
        let n = rows.len();
        let mut seen = vec![0u64; n / 64 + 1];
        let mut mark = |i: usize| { let (w, b) = (i / 64, 1u64 << (i % 64)); let was = seen[w] & b != 0; seen[w] |= b; was };
        let mut near: BinaryHeap<Reverse<Cand>> = BinaryHeap::new();
        let mut best: BinaryHeap<Cand> = BinaryHeap::new();
        for &e in entries { if (e as usize) < n && !mark(e as usize) { let c = Cand(rows.dist(e as usize, q, qn), e); near.push(Reverse(c)); best.push(c); } }
        while let Some(Reverse(c)) = near.pop() {
            if best.len() >= ef && c.0 > best.peek().unwrap().0 { break; }
            let node = c.1 as usize;
            if l > self.level[node] as usize { continue; }
            for &nb in self.list(node, l) {
                let nbi = nb as usize;
                if nbi >= n || mark(nbi) || l > self.level[nbi] as usize { continue; }   // (a stale link can lead to a node that has no such level)
                let d = Cand(rows.dist(nbi, q, qn), nb);
                if best.len() < ef || d < *best.peek().unwrap() { near.push(Reverse(d)); best.push(d); if best.len() > ef { best.pop(); } }
            }
        }
        best.into_sorted_vec()
    }

    /// The diverse choice (the paper's heuristic): walk the candidates nearest first and keep one only if it is nearer to the base than to every one already kept.
    fn select(&self, rows: &Rows, cands: &[Cand], width: usize) -> Vec<u32> {
        let mut kept: Vec<(u32, Vec<f32>)> = vec![];
        let mut out = vec![];
        for c in cands {
            if out.len() >= width { break; }
            let (v, cn) = rows.decode(c.1 as usize);
            if kept.iter().all(|(k, _)| 1.0 - dot(rows.row(*k as usize), &v) / (rows.norms[*k as usize].max(1e-12) * cn.max(1e-12)) >= c.0) {
                out.push(c.1); kept.push((c.1, v));
            }
        }
        out
    }

    /// Link row `i` (already in the matrix, the last row) into the graph. `eid` fixes its level.
    pub fn insert(&mut self, rows: &Rows, i: usize, eid: &str) {
        debug_assert_eq!(i, self.level.len());
        let lv = level_of(eid, self.p.m) as usize;
        self.l0.extend(std::iter::repeat(NONE).take(self.m0()));
        self.up.push(vec![NONE; lv * self.p.m]);
        self.level.push(lv as u8);
        let Some(entry) = self.entry else { self.entry = Some(i as u32); return };
        let (q, qn) = rows.decode(i);
        let top = self.level[entry as usize] as usize;
        let mut eps = vec![entry];
        for l in ((lv + 1)..=top).rev() { eps = vec![self.search_layer(rows, &q, qn, &eps, 1, l)[0].1]; }
        for l in (0..=lv.min(top)).rev() {
            let found: Vec<Cand> = self.search_layer(rows, &q, qn, &eps, self.p.ef_build, l).into_iter().filter(|c| c.1 as usize != i).collect();
            let mine = self.select(rows, &found, self.width(l));
            self.set_list(i, l, &mine);
            for &nb in &mine {
                let nb = nb as usize;
                let mut now: Vec<u32> = self.list(nb, l).to_vec();
                if now.contains(&(i as u32)) { continue; }
                now.push(i as u32);
                if now.len() <= self.width(l) { self.set_list(nb, l, &now); continue; }
                let (v, vn) = rows.decode(nb);
                let mut cs: Vec<Cand> = now.iter().filter(|x| (**x as usize) < rows.len()).map(|x| Cand(rows.dist(*x as usize, &v, vn), *x)).collect();
                cs.sort();
                let keep = self.select(rows, &cs, self.width(l));
                self.set_list(nb, l, &keep);
            }
            eps = found.iter().map(|c| c.1).collect();
            if eps.is_empty() { eps = vec![entry]; }
        }
        if lv > top { self.entry = Some(i as u32); }
    }

    /// Unlink row `d` BEFORE the matrix drops it (the rows are still all there): its neighbours take each other's place, and the last row's number becomes `d`.
    pub fn remove(&mut self, rows: &Rows, d: usize) {
        let n = self.level.len();
        for l in 0..=self.level[d] as usize {
            let gone: Vec<u32> = self.list(d, l).iter().copied().filter(|x| (*x as usize) < n && *x as usize != d).collect();
            for &nb in &gone {
                let nb = nb as usize;
                if l > self.level[nb] as usize { continue; }
                let mut pool: Vec<u32> = self.list(nb, l).iter().copied().filter(|x| *x as usize != d && (*x as usize) < n).collect();
                for &g in &gone { if g as usize != nb && !pool.contains(&g) { pool.push(g); } }
                if pool.len() <= self.width(l) { self.set_list(nb, l, &pool); continue; }
                let (v, vn) = rows.decode(nb);
                let mut cs: Vec<Cand> = pool.iter().map(|x| Cand(rows.dist(*x as usize, &v, vn), *x)).collect();
                cs.sort();
                let keep = self.select(rows, &cs, self.width(l));
                self.set_list(nb, l, &keep);
            }
        }
        let last = n - 1;
        if d != last {
            for l in 0..=self.level[last] as usize {
                let mut mine: Vec<u32> = self.list(last, l).iter().copied().filter(|x| *x as usize != d && (*x as usize) < n).collect();
                for &nb in &mine {
                    let nb = nb as usize;
                    if l > self.level[nb] as usize { continue; }
                    let s: Vec<u32> = self.list(nb, l).iter().map(|x| if *x as usize == last { d as u32 } else { *x }).collect();
                    self.set_list(nb, l, &s);
                }
                mine.retain(|x| *x as usize != last);
                self.set_list(last, l, &mine);
            }
            let w = self.m0();
            let (a, b) = (d * w, last * w);
            self.l0.copy_within(b..b + w, a);
            self.up.swap(d, last);
            self.level.swap(d, last);
        }
        self.l0.truncate(last * self.m0()); self.up.pop(); self.level.pop();
        match self.entry {
            Some(e) if e as usize == d => {
                self.entry = (0..self.level.len()).max_by_key(|i| (self.level[*i], Reverse(*i))).map(|i| i as u32);
            }
            Some(e) if e as usize == last => self.entry = Some(d as u32),
            _ => {}
        }
    }

    /// The rows the graph reaches for a query: the best `max(ef, k)` of the ground level, nearest first.
    pub fn search(&self, rows: &Rows, q: &[f32], qn: f32, k: usize) -> Vec<usize> {
        let Some(entry) = self.entry else { return vec![] };
        let mut eps = vec![entry];
        for l in (1..=self.level[entry as usize] as usize).rev() { eps = vec![self.search_layer(rows, q, qn, &eps, 1, l)[0].1]; }
        self.search_layer(rows, q, qn, &eps, self.p.ef.max(k), 0).into_iter().map(|c| c.1 as usize).collect()
    }
}
