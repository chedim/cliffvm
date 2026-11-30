//! THE ENGINE'S ENTITY MAPS USE A FAST HASHER (#1143, Memo 2026-11-29: SipHash, the standard hasher, was 5% of the samples of a boot: `core.docs`, `deps` and `reads` are keyed by entity ids, thousands of lookups a round).
//! The hasher (`cliffvm::fastmap`) must hash equal keys equally, spread the ids the seat really has (long common prefixes, a counter at the end), and cost a fraction of SipHash.
use cliffvm::fastmap::{Fx, Map};
use std::collections::hash_map::DefaultHasher;
use std::hash::{BuildHasher, BuildHasherDefault, Hash, Hasher};

fn fx<T: Hash + ?Sized>(t: &T) -> u64 { let mut h = Fx::default(); t.hash(&mut h); h.finish() }
fn eids(n: usize) -> Vec<String> { (0..n).map(|i| format!("membrane::Chat:main:message:{}-{:08}:turn:round:{}", 1795990000000u64 + (i as u64) * 37, i, i % 9)).collect() }

#[test]
fn equal_keys_hash_equally_and_different_keys_differ() {
    assert_eq!(fx("Word:lemma:the"), fx("Word:lemma:the"));
    assert_ne!(fx("Word:lemma:the"), fx("Word:lemma:then"));
    assert_ne!(fx(&("Thing:a".to_string(), "x".to_string())), fx(&("Thing:a".to_string(), "y".to_string())), "a pair differs in its second part");
    assert_ne!(fx("ab"), fx("ba"), "order matters");
}

#[test]
fn the_ids_of_a_seat_spread_over_the_buckets_as_well_as_siphash_does() {
    let ids = eids(20_000);
    let buckets = 4096usize;
    let worst = |f: &dyn Fn(&String) -> u64| { let mut c = vec![0usize; buckets]; for k in &ids { c[(f(k) as usize) & (buckets - 1)] += 1; } *c.iter().max().unwrap() };
    let sip = BuildHasherDefault::<DefaultHasher>::default();
    let (w_fx, w_sip) = (worst(&|k| fx(k)), worst(&|k| sip.hash_one(k)));
    let mean = ids.len() / buckets;
    eprintln!("HASH spread over {buckets} buckets, mean {mean}: fx worst {w_fx}, siphash worst {w_sip}");
    assert!(w_fx <= mean * 4 + 8, "the fullest bucket holds {w_fx} of a mean {mean}: the low bits are used and must be spread");
}

#[test]
fn the_map_is_a_hash_map_that_works_and_hashing_costs_a_fraction_of_siphash() {
    let ids = eids(50_000);
    let mut m: Map<String, usize> = Map::default();
    for (i, k) in ids.iter().enumerate() { m.insert(k.clone(), i); }
    assert_eq!(m.len(), ids.len());
    assert!(ids.iter().enumerate().all(|(i, k)| m.get(k) == Some(&i)), "every key finds its value");
    assert_eq!(m.get("membrane::nope"), None);
    let t = std::time::Instant::now(); let mut a = 0u64; for _ in 0..8 { for k in &ids { a ^= fx(k); } } let t_fx = t.elapsed();
    let sip = BuildHasherDefault::<DefaultHasher>::default();
    let t = std::time::Instant::now(); let mut b = 0u64; for _ in 0..8 { for k in &ids { b ^= sip.hash_one(k); } } let t_sip = t.elapsed();
    eprintln!("HASH 400k ids: fx {t_fx:?}, siphash {t_sip:?} ({a} {b})");
    assert!(t_fx * 2 < t_sip, "fx {t_fx:?} against siphash {t_sip:?}: at least twice as fast");
}
