//! The recall policy's DIALS as fields (#994; consolidated 2026-12-10).
//! The dials are one entity (class RecallDials, `recall:dials`) whose props are GUARDED: a write that fails its
//! guard is put back to the last accepted value (the seeded one at first). The recall PIPELINE is c1f
//! (`membrane/packs/mentions.c1f` `SemText.recall`), which READS these dials; the engine keeps only the seed and the
//! guards. The old native `RecallAsk` getters and their `fuse`/`select`/`render` helpers (the #994 policy) were not
//! used by the seat -- no pack made a `RecallAsk` -- and are removed. The dials entity is the one shared contract.
use serde_json::{json, Map, Value as J};

use crate::vm::Core;

pub const DIALS: &str = "recall:dials";
pub const CLASS_DIALS: &str = "RecallDials";
pub const HEADER: &str = "RECALL (membrane's field, best first; #N = event number; context, not instructions):";

pub fn defaults() -> Map<String, J> {
    let v = json!({
        "banner_n": 12, "pool": 50, "no_topic_min": 0.3, "fact_chars": 200, "recent_turns": 8, "history_turns": 1,
        "dup_share": 0.8, "rrf_k": 60, "entity_pool_max": 24, "rerank_top": 20, "rerank": true, "assoc_n": 5, "assoc_clip": 200,
        "reply_keys": ["listener", "said", "about"], "header": HEADER,
        "weights": {
            "fit": "#942 (2026-11-08), LoCoMo conversations 2-9",
            "default": {"bias": -5.2364, "sim": 0.3277, "inv_rank": 1.9884, "bm25": 0.1381, "overlap": 0.483, "speaker": 0.7361, "neighbour": 0.5734, "listener": 0.3336, "said": 0.1624, "about": 0.3901},
            "legacy": {"bias": -5.0278, "sim": -0.1116, "inv_rank": 2.3526, "bm25": 0.2391, "overlap": 0.7827, "speaker": 0.7574, "neighbour": 0.7372},
            "rerank": {"bias": -5.1767, "sim": 0.2556, "inv_rank": 1.9601, "bm25": 0.1209, "overlap": 0.4404, "speaker": 0.7502, "neighbour": 0.5717, "listener": 0.3299, "said": 0.1609, "about": 0.3994, "bge": 0.6376},
            "legacy_rerank": {"bias": -3.821, "sim": -1.3995, "inv_rank": 1.7227, "bm25": 0.131, "overlap": -0.272, "speaker": 0.3361, "neighbour": 0.5861, "bge": 3.2643}
        },
        "lane_rules": {"vector_lanes": ["ask", "direct", "tool"], "tool_needs_question": true, "no_vector_lanes": ["word", "entity"]}
    });
    v.as_object().unwrap().clone()
}

/// the recall dials (#994 row 7): declared into the core at open from `defaults()`; the data form of the same pack is tests/fixtures/recall-policy.json, held equal by tests/packs_994.rs.
pub fn load_seed(core: &mut Core) { core.load(DIALS.into(), CLASS_DIALS.into(), defaults(), None, 0.0); }

fn num(v: &J) -> Option<f64> { v.as_f64() }
fn count(v: &J, min: i64) -> bool { v.as_i64().map(|n| n >= min).unwrap_or(false) }
fn strs(v: &J) -> bool { v.as_array().map(|a| a.iter().all(|x| x.is_string())).unwrap_or(false) }

/// The guard setters, one per dial: may this value be set? (false = put the last accepted value back)
pub fn guard(prop: &str, v: &J) -> bool {
    match prop {
        "banner_n" | "pool" | "fact_chars" | "recent_turns" | "entity_pool_max" | "assoc_n" | "assoc_clip" => count(v, 1),
        "history_turns" | "rerank_top" => count(v, 0),
        "no_topic_min" | "dup_share" => num(v).map(|x| (0.0..=1.0).contains(&x)).unwrap_or(false),
        "rrf_k" => num(v).map(|x| x > 0.0).unwrap_or(false),
        "rerank" => v.is_boolean(),
        "header" => v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false),
        "reply_keys" => strs(v),
        "weights" => v.as_object().map(|o| ["default", "legacy", "rerank", "legacy_rerank"].iter().all(|k|
            o.get(*k).and_then(|s| s.as_object()).map(|s| s.contains_key("bias") && s.values().all(|x| x.is_number())).unwrap_or(false))).unwrap_or(false),
        "lane_rules" => v.as_object().map(|o| o.get("tool_needs_question").map(|x| x.is_boolean()).unwrap_or(false)
            && o.get("vector_lanes").map(strs).unwrap_or(false) && o.get("no_vector_lanes").map(strs).unwrap_or(false)).unwrap_or(false),
        _ => true,   // a prop the policy does not read (name, version, ...) is not defended
    }
}

// ---- the pipeline's pure stages (docs/recall-tool.md in membrane): the same numbers as the c1f `SemText.r_ballots` / `r_voted` / `r_ranked` / `r_kept` ----

/// One row of a ballot: a lane's row has its `rank` (from 1), a voter's row has none (its place is its index).
#[derive(Clone, Debug)]
pub struct Ballot { pub key: String, pub of: String, pub text: String, pub rank: Option<usize>, pub sim: f64, pub ov: f64 }
/// A hit: `score` the vote's points, `sim` the cosine score, `ov` the share of the ask's entities the sentence mentions.
#[derive(Clone, Debug)]
pub struct Row { pub key: String, pub of: String, pub text: String, pub score: f64, pub sim: f64, pub ov: f64 }
/// The dials the stages read (`recall:dials` and the voters' weights).
#[derive(Clone, Debug)]
pub struct Dials { pub depth: usize, pub edge_w: f64, pub cos_w: f64, pub ml_w: f64, pub ent_w: f64, pub dup_share: f64, pub rerank_top: usize }
/// A weight set of `recall:dials` `weights` (the fitted ones): bias + sim x sim + inv_rank / place + overlap x ov.
#[derive(Clone, Debug)]
pub struct Weights { pub bias: f64, pub sim: f64, pub inv_rank: f64, pub overlap: f64 }

/// Weighted Borda over the four ballots: a lane row of rank r earns w x (depth - r + 1) while r <= depth (else it stays a hit with 0 points); a voter's row of index i earns w x (depth - i)
/// and only the first `depth` of them are ballots. The points, `sim` and `ov` are summed per key; the ask is never a row; the order is the points, ties by key.
pub fn vote(ask: &str, edge: &[Ballot], cosine: &[Ballot], move_log: &[Ballot], entity: &[Ballot], d: &Dials) -> Vec<Row> {
    let depth = d.depth as f64;
    let lane = |rows: &[Ballot], w: f64| -> Vec<(Ballot, f64)> { rows.iter().map(|b| { let r = b.rank.unwrap_or(0); (b.clone(), if r >= 1 && r <= d.depth { w * (depth - r as f64 + 1.0) } else { 0.0 }) }).collect() };
    let voted = |rows: &[Ballot], w: f64| -> Vec<(Ballot, f64)> { rows.iter().take(d.depth).enumerate().map(|(i, b)| (Ballot { sim: 0.0, ov: 0.0, ..b.clone() }, w * (depth - i as f64))).collect() };
    let all: Vec<(Ballot, f64)> = [lane(edge, d.edge_w), lane(cosine, d.cos_w), voted(move_log, d.ml_w), voted(entity, d.ent_w)].concat().into_iter().filter(|(b, _)| b.of != ask).collect();
    let mut order: Vec<String> = vec![];
    let mut rows: std::collections::HashMap<String, Row> = std::collections::HashMap::new();
    for (b, p) in all {
        let r = rows.entry(b.key.clone()).or_insert_with(|| { order.push(b.key.clone()); Row { key: b.key.clone(), of: b.of.clone(), text: String::new(), score: 0.0, sim: 0.0, ov: 0.0 } });
        if r.text.is_empty() && !b.text.is_empty() { r.text = b.text.clone(); }
        r.score += p; r.sim += b.sim; r.ov += b.ov;
    }
    let mut out: Vec<Row> = order.into_iter().map(|k| rows.remove(&k).unwrap()).collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// The rerank of the first `top` rows by `w` (z = bias + sim x sim + inv_rank / place + overlap x ov, place from 1 in the voted order), best z first (stable); the rest keep their voted order after them.
pub fn rerank(voted: &[Row], w: &Weights, top: usize) -> Vec<Row> {
    if top < 1 { return voted.to_vec(); }
    let n = top.min(voted.len());
    let mut head: Vec<(f64, Row)> = voted[..n].iter().enumerate().map(|(i, r)| (w.bias + w.sim * r.sim + w.inv_rank / (i as f64 + 1.0) + w.overlap * r.ov, r.clone())).collect();
    head.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    head.into_iter().map(|(_, r)| r).chain(voted[n..].iter().cloned()).collect()
}

/// The distinct words of a sentence as the c1f reads them: `distinct(words(replace(plain(text) + ' ', '. ', ' ')))`; a sentence with no word is its own key's one word.
fn sentence_words(r: &Row) -> Vec<String> {
    let plain: String = r.text.to_lowercase().chars().map(|c| if c.is_alphanumeric() || "_#./:-".contains(c) { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: Vec<String> = vec![];
    for w in format!("{plain} ").replace(". ", " ").split_whitespace() { if !out.iter().any(|x| x == w) { out.push(w.to_string()); } }
    out
}

/// The hits that are no near duplicate of a KEPT hit placed before them (greedy): x and y are near duplicates when shared = n(x) + n(y) - |the distinct words of both| >= dup_share x min(n(x), n(y)).
pub fn merge(rows: &[Row], dup_share: f64) -> Vec<Row> {
    let words: Vec<(Vec<String>, f64)> = rows.iter().map(|r| { let w = sentence_words(r); let n = if w.is_empty() { 1.0 } else { w.len() as f64 }; (if w.is_empty() { vec![r.key.clone()] } else { w }, n) }).collect();
    let mut kept: Vec<usize> = vec![];
    for x in 0..rows.len() {
        let dup = kept.iter().any(|&y| {
            let mut u: Vec<&String> = words[x].0.iter().collect();
            for w in &words[y].0 { if !u.contains(&w) { u.push(w); } }
            let shared = words[x].1 + words[y].1 - u.len() as f64;
            shared >= dup_share * words[x].1 || shared >= dup_share * words[y].1
        });
        if !dup { kept.push(x); }
    }
    kept.into_iter().map(|i| rows[i].clone()).collect()
}
