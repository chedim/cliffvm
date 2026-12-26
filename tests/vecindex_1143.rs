//! #1143: `near` over a graph index (src/vecindex.rs). The data is SYNTHETIC: unit vectors of 1024 numbers in gaussian clusters (a cluster centre plus noise of the same
//! length), the queries held out (drawn the same way, never stored). The recall is measured against the exact scan of the same rows (`near_exact`).
//! The numbers in `IndexParams` here are the TEST's choice, proposals and not the engine's (it has none). `cargo test --release --test vecindex_1143 -- --ignored --nocapture`
//! prints the full table (`VINDEX_N=5000,50000,200000` names the sizes).
use cliffvm::vecstore::{f16_to_f32, f32_to_f16, ClassVecs, IndexParams, VecStores};

const DIM: usize = 1024;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64 }
    fn gauss(&mut self) -> f32 { ((-2.0 * self.next().ln()).sqrt() * (std::f64::consts::TAU * self.next()).cos()) as f32 }
}
fn unit(v: &mut [f32]) { let n = v.iter().map(|x| x * x).sum::<f32>().sqrt(); v.iter_mut().for_each(|x| *x /= n); }

/// `clusters` unit centres, then points = centre + noise (both unit-scaled), renormalised.
struct Data { centres: Vec<Vec<f32>>, rng: Rng }
impl Data {
    fn new(clusters: usize, seed: u64) -> Data {
        let mut rng = Rng(seed);
        let centres = (0..clusters).map(|_| { let mut c: Vec<f32> = (0..DIM).map(|_| rng.gauss()).collect(); unit(&mut c); c }).collect();
        Data { centres, rng }
    }
    fn point(&mut self) -> Vec<f32> {
        let c = (self.rng.next() * self.centres.len() as f64) as usize;
        let mut noise: Vec<f32> = (0..DIM).map(|_| self.rng.gauss()).collect(); unit(&mut noise);
        let mut v: Vec<f32> = self.centres[c].iter().zip(&noise).map(|(a, b)| a + b).collect(); unit(&mut v); v
    }
}
fn words(v: &[f32]) -> Vec<u16> { v.iter().map(|x| f32_to_f16(*x).unwrap()).collect() }
fn proposal() -> IndexParams { IndexParams { from: 1000, m: 16, ef_build: 100, ef: 64 } }   // proposal, not approved

fn filled(n: usize, params: Option<IndexParams>) -> (VecStores, Data) {
    let mut d = Data::new((n / 100).max(20), 42);
    let mut s = VecStores::default();
    s.set_index(params).unwrap();
    for i in 0..n { s.put("V", &format!("V:{i}"), &words(&d.point())).unwrap(); }
    (s, d)
}
fn eids(r: &[(String, f32)]) -> Vec<String> { r.iter().map(|x| x.0.clone()).collect() }
fn recall(c: &ClassVecs, d: &mut Data, queries: usize, k: usize) -> f64 {
    let mut hit = 0; 
    for _ in 0..queries {
        let q = d.point();
        let want = eids(&c.near_exact(&q, k));
        let got = eids(&c.near(&q, k));
        hit += want.iter().filter(|e| got.contains(e)).count();
    }
    hit as f64 / (queries * k) as f64
}

#[test]
fn the_branchless_decode_is_the_decode_for_every_finite_half() {
    for h in 0..=u16::MAX { if (h >> 10) & 0x1f == 31 { continue; } assert_eq!(cliffvm::vecindex::f16_finite(h).to_bits(), f16_to_f32(h).to_bits(), "{h:#06x}"); }
}

#[test]
fn the_exact_scan_scores_as_the_four_lane_sum_of_the_decoded_rows() {
    let (s, mut d) = filled(300, None);
    let q = d.point();
    let c = s.class("V").unwrap();
    for (e, score) in c.near_exact(&q, 5) {
        let row = c.row(&e).unwrap();
        let mut lane = [0f32; 4];
        for (r, h) in row.chunks(4).zip(q.chunks(4)) { for j in 0..r.len() { lane[j] += f16_to_f32(r[j]) * h[j]; } }
        let dot = (lane[0] + lane[1]) + (lane[2] + lane[3]);
        let norm = row.iter().map(|h| f16_to_f32(*h).powi(2)).sum::<f32>().sqrt();
        let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert_eq!(score.to_bits(), (dot / (norm.max(1e-12) * qn)).to_bits(), "{e}");
    }
}

#[test]
fn a_class_below_the_owners_size_stays_the_exact_scan() {
    let (s, mut d) = filled(900, Some(proposal()));
    let c = s.class("V").unwrap();
    assert!(!c.indexed());
    for _ in 0..5 { let q = d.point(); assert_eq!(c.near(&q, 8), c.near_exact(&q, 8)); }
}

#[test]
fn an_indexed_class_finds_what_the_scan_finds() {
    let (s, mut d) = filled(5000, Some(proposal()));
    let c = s.class("V").unwrap();
    assert!(c.indexed());
    let r = recall(c, &mut d, 100, 8);
    println!("recall@8 on 5000 clustered vectors, 100 held-out queries: {r:.3}");
    assert!(r >= 0.9, "{r}");
    // a hit is scored as the scan scores it
    let q = d.point();
    let exact = c.near_exact(&q, 1000);
    for (e, sc) in c.near(&q, 8) { assert_eq!(exact.iter().find(|x| x.0 == e).unwrap().1.to_bits(), sc.to_bits()); }
}

#[test]
fn the_index_follows_inserts_updates_and_removals() {
    let (mut s, mut d) = filled(3000, Some(proposal()));
    for i in (0..3000).filter(|i| i % 3 == 0) { assert!(s.remove("V", &format!("V:{i}"))); }          // a third leave
    for i in 3000..3600 { s.put("V", &format!("V:{i}"), &words(&d.point())).unwrap(); }                // new ones land
    for i in (1..3000).step_by(7).filter(|i| i % 3 != 0) { s.put("V", &format!("V:{i}"), &words(&d.point())).unwrap(); }      // some change their vector
    let c = s.class("V").unwrap();
    assert!(c.indexed());
    assert_eq!(c.len(), 2000 + 600);
    for _ in 0..30 { let q = d.point(); for (e, _) in c.near(&q, 20) { let n: usize = e[2..].parse().unwrap(); assert!(n >= 3000 || n % 3 != 0, "{e} was removed"); } }
    let r = recall(c, &mut d, 100, 8);
    println!("recall@8 after removing a third, adding 600, changing 286: {r:.3}");
    assert!(r >= 0.9, "{r}");
    // empty again: no index, and a first vector starts over
    let all: Vec<String> = (0..3600).map(|i| format!("V:{i}")).collect();
    for e in &all { s.remove("V", e); }
    assert_eq!(s.class("V").map_or(0, |c| c.len()), 0);
    s.put("V", "V:x", &words(&d.point())).unwrap();
    assert_eq!(s.class("V").unwrap().near(&d.point(), 3).len(), 1);
}

#[test]
fn an_index_set_after_the_vectors_loaded_is_built_from_them() {
    let (mut s, mut d) = filled(2000, None);
    assert!(!s.class("V").unwrap().indexed());
    s.set_index(Some(proposal())).unwrap();
    assert!(s.class("V").unwrap().indexed());
    assert!(recall(s.class("V").unwrap(), &mut d, 50, 8) >= 0.9);
}

#[test]
fn the_boot_facts_come_all_four_or_none() {
    let facts = |keep: &[&str]| { let keep: Vec<String> = keep.iter().map(|s| s.to_string()).collect(); move |k: &str| if keep.iter().any(|x| x == k) { Some(8u64) } else { None } };
    assert_eq!(IndexParams::from_facts(facts(&[])).unwrap(), None);
    let all = ["vector_index_from", "vector_index_m", "vector_index_ef_build", "vector_index_ef"];
    assert_eq!(IndexParams::from_facts(facts(&all)).unwrap(), Some(IndexParams { from: 8, m: 8, ef_build: 8, ef: 8 }));
    let e = IndexParams::from_facts(facts(&all[..3])).unwrap_err();
    assert!(e.contains("vector_index_ef") && e.contains("all four"), "{e}");
    let one = |k: &str| if k == "vector_index_m" { Some(1u64) } else { Some(8) };
    assert!(IndexParams::from_facts(one).unwrap_err().contains("vector_index_m"));
}

/// The scan as it was before the index (a branchy f16 decode per number), for the table's speed column.
fn old_scan(c: &ClassVecs, ids: &[String], q: &[f32]) -> f32 {
    let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    let mut best = f32::MIN;
    for e in ids { let row = c.row(e).unwrap(); let mut lane = [0f32; 4];
        for (r, h) in row.chunks(4).zip(q.chunks(4)) { for j in 0..r.len() { lane[j] += f16_to_f32(r[j]) * h[j]; } }
        best = best.max(((lane[0] + lane[1]) + (lane[2] + lane[3])) / qn); }
    best
}

/// The measured table: every size x k, the exact scan against the index, build and insert cost, memory. Not part of the suite (it takes minutes at 200,000).
#[test]
#[ignore]
fn the_table() {
    let sizes: Vec<usize> = std::env::var("VINDEX_N").unwrap_or("5000,50000,200000".into()).split(',').map(|x| x.parse().unwrap()).collect();
    for n in sizes {
        let mut d = Data::new((n / 100).max(20), 42);
        let mut s = VecStores::default();
        let rows: Vec<Vec<u16>> = (0..n).map(|_| words(&d.point())).collect();
        for (i, w) in rows.iter().enumerate() { s.put("V", &format!("V:{i}"), w).unwrap(); }
        let flat = s.bytes();
        let t = std::time::Instant::now();
        s.set_index(Some(IndexParams { from: 1, ..proposal() })).unwrap();
        let build = t.elapsed();
        let c = s.class("V").unwrap();
        println!("N={n} clusters={} build={:.1}s ({:.0} us/vector) memory flat={:.1}MB indexed={:.1}MB (+{:.1}MB)", (n / 100).max(20), build.as_secs_f64(), build.as_micros() as f64 / n as f64, flat as f64 / 1e6, s.bytes() as f64 / 1e6, (s.bytes() - flat) as f64 / 1e6);
        let qs: Vec<Vec<f32>> = (0..200).map(|_| d.point()).collect();
        for k in [1usize, 3, 8, 20] {
            let (mut hit, mut te, mut ti) = (0, 0u128, 0u128);
            for q in &qs {
                let t = std::time::Instant::now(); let want = eids(&c.near_exact(q, k)); te += t.elapsed().as_nanos();
                let t = std::time::Instant::now(); let got = eids(&c.near(q, k)); ti += t.elapsed().as_nanos();
                hit += want.iter().filter(|e| got.contains(e)).count();
            }
            println!("  k={k:<2} recall={:.3} exact={:.3}ms index={:.3}ms speedup={:.1}x", hit as f64 / (qs.len() * k) as f64, te as f64 / qs.len() as f64 / 1e6, ti as f64 / qs.len() as f64 / 1e6, te as f64 / ti as f64);
        }
        let ids: Vec<String> = (0..n).map(|i| format!("V:{i}")).collect();
        let t = std::time::Instant::now(); for q in qs.iter().take(20) { std::hint::black_box(old_scan(c, &ids, q)); }
        println!("  the scan before the index (scalar decode, no sort): {:.3}ms", t.elapsed().as_secs_f64() * 1e3 / 20.0);
        // one more vector, and one removal, on the built index
        let t = std::time::Instant::now(); for i in 0..100 { s.put("V", &format!("N:{i}"), &words(&d.point())).unwrap(); } let ins = t.elapsed() / 100;
        let t = std::time::Instant::now(); for i in 0..100 { s.remove("V", &format!("N:{i}")); } let rem = t.elapsed() / 100;
        println!("  insert={:.2}ms remove={:.2}ms (each, on the built index)", ins.as_secs_f64() * 1e3, rem.as_secs_f64() * 1e3);
    }
}
