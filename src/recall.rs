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

// ---- the builtin `recall(ask)`: the whole pipeline, read where it is needed (docs/recall-tool.md in membrane) ----
// The numbers the c1f keeps as getters of SemText (packs/mentions.c1f), with the values they have there: the window's ratio and length, the vote's depth and the voters' weights.
pub const WINDOW: usize = 6;
pub const RATIO: f64 = 0.5;
pub const VOTE_DEPTH: usize = 20;
pub const W_EDGE: f64 = 0.125;
pub const W_COSINE: f64 = 0.125;
pub const W_MOVELOG: f64 = 2.0;
pub const W_ENTITY: f64 = 0.75;

use crate::expr::{World, V};

fn s_of(v: &V) -> Option<String> { match v { V::Str(s) | V::Ent(s) => Some(s.clone()), _ => None } }
fn f_of(v: &V) -> Option<f64> { match v { V::Int(n) => Some(*n as f64), V::Float(f) => Some(*f), _ => None } }
fn list_of(v: V) -> Vec<V> { match v { V::List(l) => l, _ => vec![] } }
fn dial(w: &dyn World, p: &str) -> V { w.attr(DIALS, p) }

/// A chat text's place: its message's eid (`<chat>:message:<key>`), when the text is `<message>:body`.
fn msg_of(eid: &str) -> Option<String> {
    if !(eid.starts_with("membrane::Chat:") && eid.contains(":message:") && eid.ends_with(":body")) { return None; }
    let (a, b) = eid.split_once(":message:")?;
    Some(format!("{a}:message:{}", b.split(':').next().unwrap_or("")))
}

/// The window: (text, weight) for the ask and the texts before it in the chat's order (the ask 1, then x RATIO each), through `<message>.prev`; any other text is a window of itself alone.
fn window(w: &dyn World, ask: &str) -> Vec<(String, f64)> {
    let Some(m0) = msg_of(ask) else { return vec![(ask.to_string(), 1.0)] };
    let mine = format!("{m0}{}", if ask.ends_with(":turn:response:body") { " 1" } else { " 0" });
    let mut ms = vec![m0.clone()];
    while ms.len() <= WINDOW { match s_of(&w.attr(ms.last().unwrap(), "prev")) { Some(p) => ms.push(p), None => break } }
    let mut seq: Vec<(String, String)> = ms.iter().flat_map(|m| [(format!("{m}:turn:response:body"), format!("{m} 1")), (format!("{m}:body"), format!("{m} 0"))]).collect();
    seq.sort_by(|a, b| b.1.cmp(&a.1));
    let have: Vec<(String, String)> = seq.into_iter().filter(|(t, s)| *s <= mine && !crate::expr::nullish(&w.attr(t, "text"))).take(WINDOW).collect();
    have.into_iter().enumerate().map(|(i, (t, _))| (t, RATIO.powi(i as i32))).collect()
}

fn sentences(w: &dyn World, eid: &str) -> Vec<(i64, String)> {   // (start, text): a text's `sentences` are dicts {start, end, text}
    list_of(w.attr(eid, "sentences")).into_iter().filter_map(|s| match s {
        V::Dict(d) => { let get = |k: &str| d.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()); Some((f_of(&get("start")?)? as i64, s_of(&get("text")?)?)) }
        _ => None,
    }).collect()
}

fn vector(w: &dyn World, text: &str, start: i64) -> Option<Vec<f64>> {
    match w.attr(&format!("Vector:of:{}:s:{}", text.replace("::", "/"), start), "v") { V::List(l) if !l.is_empty() => l.iter().map(f_of).collect(), _ => None }
}

/// The query of the cosine lane: the window's texts' vectors, each the unit of the sum of its sentence vectors, summed with the window's weights. None while no text has a vector.
fn query(w: &dyn World, win: &[(String, f64)]) -> Option<Vec<f64>> {
    let mut acc: Option<Vec<f64>> = None;
    for (t, wt) in win {
        let vs: Vec<Vec<f64>> = sentences(w, t).iter().filter_map(|(st, _)| vector(w, t, *st)).collect();
        if vs.is_empty() { continue; }
        let mut sum = vec![0.0; vs[0].len()];
        for v in &vs { if v.len() == sum.len() { for (a, b) in sum.iter_mut().zip(v) { *a += b; } } }
        let n = sum.iter().map(|x| x * x).sum::<f64>().sqrt();
        let unit: Vec<f64> = if n > 1e-12 { sum.iter().map(|x| x / n).collect() } else { sum };
        let a = acc.get_or_insert_with(|| vec![0.0; unit.len()]);
        if a.len() == unit.len() { for (x, u) in a.iter_mut().zip(&unit) { *x += wt * u; } }
    }
    acc
}

/// The cosine lane: the `pool` sentences nearest the query, the ask's own left out, ranked from 1.
fn cosine(w: &dyn World, ask: &str, q: &[f64], pool: i64) -> Vec<Ballot> {
    let args = [V::List(q.iter().map(|x| V::Float(*x)).collect()), V::Str("Vector".into()), V::Int(pool)];
    let Some(Ok(V::List(hits))) = w.host("near", &args) else { return vec![] };
    let mut out: Vec<Ballot> = vec![];
    for h in hits {
        let V::Dict(d) = h else { continue };
        let get = |k: &str| d.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let (Some(eid), Some(score)) = (get("eid").and_then(|v| s_of(&v)), get("score").and_then(|v| f_of(&v))) else { continue };
        let (Some(of), Some(start)) = (s_of(&w.attr(&eid, "of")), f_of(&w.attr(&eid, "start"))) else { continue };
        if of == ask { continue; }
        let text = sentences(w, &of).into_iter().find(|s| s.0 == start as i64).map(|s| s.1).unwrap_or_default();
        out.push(Ballot { key: format!("{of}#{}", start as i64), of, text, rank: Some(out.len() + 1), sim: score, ov: 0.0 });
    }
    out
}

/// The edge lane: the sentences that mention the entities of the window's texts; a shared entity adds (the window text's weight) x 1 / (the sentences that mention it); at most `entity_pool_max`.
fn edge(w: &dyn World, ask: &str, win: &[(String, f64)], pool: usize) -> Vec<Ballot> {
    let mut groups: std::collections::HashMap<String, (f64, f64, String, usize)> = std::collections::HashMap::new();
    for (t, wt) in win {
        for m in list_of(w.attr(t, "mentions")).iter().filter_map(|m| s_of(m)) {
            let rows = list_of(w.attr(&m, "mentioned_in"));
            if rows.is_empty() || (m.starts_with("Word:") && matches!(w.attr(&m, "grammar"), V::Bool(true))) { continue; }
            let p = wt * (1.0 / rows.len() as f64);
            for r in rows {
                let V::Dict(d) = r else { continue };
                let get = |k: &str| d.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                let (Some(text), Some(sent)) = (get("text").and_then(|v| s_of(&v)), get("sentence").and_then(|v| f_of(&v))) else { continue };
                let g = groups.entry(format!("{text}#{}", sent as i64)).or_insert((0.0, 0.0, text.clone(), sent as usize));
                g.0 += p; if *t == ask { g.1 += 1.0; }
            }
        }
    }
    let mut best: Vec<(String, (f64, f64, String, usize))> = groups.into_iter().collect();
    best.sort_by(|a, b| a.0.cmp(&b.0));
    best.sort_by(|a, b| b.1 .0.partial_cmp(&a.1 .0).unwrap_or(std::cmp::Ordering::Equal));
    best.truncate(pool + sentences(w, ask).len());
    let n = list_of(w.attr(ask, "mentions")).len() as f64;
    let mut out: Vec<Ballot> = vec![];
    for (_, (_, d, text, sent)) in best.into_iter().filter(|(_, g)| g.2 != ask).take(pool) {
        let ss = sentences(w, &text);
        let Some((start, stext)) = ss.get(sent).cloned() else { continue };
        out.push(Ballot { key: format!("{text}#{start}"), of: text, text: stext, rank: Some(out.len() + 1), sim: 0.0, ov: if n > 0.0 { d / n } else { 0.0 } });
    }
    out
}

// ---- the entity-recall voter (packs/entityrecall.c1f): the texts that moved the entities nearest the query, by the worldline of each entity ----
pub const ENT_K: usize = 8;
pub const ENT_OVER: usize = 4;
pub const ENT_DEPTH: usize = 20;
pub const ENT_COVER: f64 = 0.9;
pub const FIELD_MATURE: f64 = 40.0;

fn dget(v: &V, k: &str) -> Option<V> { match v { V::Dict(d) => d.iter().find(|(n, _)| n == k).map(|(_, x)| x.clone()), _ => None } }
fn vec_attr(w: &dyn World, eid: &str, prop: &str) -> Option<Vec<f64>> { match w.attr(eid, prop) { V::List(l) if !l.is_empty() => l.iter().map(f_of).collect(), _ => None } }
fn unit(x: &[f64]) -> Vec<f64> { let n = x.iter().map(|v| v * v).sum::<f64>().sqrt(); if n > 1e-12 { x.iter().map(|v| v / n).collect() } else { x.to_vec() } }
fn dot(a: &[f64], b: &[f64]) -> f64 { a.iter().zip(b).map(|(x, y)| x * y).sum() }

/// `vmean(ids)`: the mean of the unit vectors `v` of the entities (the unit in f64, the sum in f32 in list order, the division in f64); an id with no vector is skipped.
fn vmean(w: &dyn World, ids: &[String]) -> Option<Vec<f64>> {
    let mut acc: Vec<f32> = vec![]; let mut n = 0usize;
    for id in ids {
        let Some(x) = vec_attr(w, id, "v") else { continue };
        let u = unit(&x);
        if n == 0 { acc = vec![0.0; u.len()]; }
        if u.len() != acc.len() { return None; }
        for (s, p) in acc.iter_mut().zip(&u) { *s += *p as f32; }
        n += 1;
    }
    if n == 0 { None } else { Some(acc.iter().map(|x| *x as f64 / n as f64).collect()) }
}

fn near_of(w: &dyn World, q: &[f64], class: &str, k: usize) -> Vec<String> {
    let args = [V::List(q.iter().map(|x| V::Float(*x)).collect()), V::Str(class.into()), V::Int(k as i64)];
    let Some(Ok(V::List(hits))) = w.host("near", &args) else { return vec![] };
    hits.iter().filter_map(|h| dget(h, "eid").and_then(|e| s_of(&e))).filter_map(|e| s_of(&w.attr(&e, "of"))).collect()
}

/// The ballots of entity recall for the ask: the `ENT_DEPTH` best sentences, best first (key, of, text); the ask is never one.
fn entity_votes(w: &dyn World, ask: &str, q: &[f64]) -> Vec<Ballot> {
    let bg = vec_attr(w, "FieldBg:all", "v").filter(|b| b.len() == q.len());
    let qc = match &bg { Some(b) => unit(&q.iter().zip(b).map(|(x, y)| x - y).collect::<Vec<_>>()), None => unit(q) };
    let mut cands: Vec<String> = vec![];
    for e in near_of(w, q, "FieldState", ENT_OVER * ENT_K).into_iter().chain(near_of(w, q, "FieldEpisode", ENT_OVER * ENT_K)) {
        if !cands.contains(&e) && matches!(w.attr(&format!("FieldState:{e}"), "v"), V::List(_)) { cands.push(e); }
    }
    let mut scored: Vec<(String, f64)> = vec![];
    for e in &cands {
        let st = format!("FieldState:{e}");
        let n = f_of(&w.attr(&st, "n")).unwrap_or(0.0);
        let eps = list_of(w.attr(&st, "eps"));
        let rk = f_of(&w.attr(&st, "run_k")).unwrap_or(0.0);
        let old = n >= FIELD_MATURE && !eps.is_empty();
        let ep_n: f64 = eps.iter().filter_map(|x| dget(x, "n").and_then(|v| f_of(&v))).sum();
        let mean = !old || ep_n + rk < ENT_COVER * n;
        let own: Option<Vec<f64>> = if mean {
            let mut ids: Vec<String> = vec![];
            for m in list_of(w.attr(e, "mentioned_in")) {
                let (Some(t), Some(si)) = (dget(&m, "text").and_then(|v| s_of(&v)), dget(&m, "sentence").and_then(|v| f_of(&v))) else { continue };
                let applied = f_of(&w.attr(&t, "field_n")).unwrap_or(0.0) as usize;
                if let Some((start, _)) = sentences(w, &t).into_iter().take(applied).nth(si as usize) { ids.push(format!("Vector:of:{}:s:{start}", t.replace("::", "/"))); }
            }
            vmean(w, &ids)
        } else { None };
        let mut pts: Vec<Vec<f64>> = vec![];
        if old {
            for x in &eps { if let Some(v) = dget(x, "e").and_then(|e| s_of(&e)).and_then(|e| vec_attr(w, &e, "v")) { pts.push(v); } }
            if rk > 0.0 { if let Some(acc) = vec_attr(w, &st, "run_acc") { pts.push(acc.iter().map(|x| x / rk).collect()); } }
            if let Some(o) = own { pts.push(o); }
        } else if let Some(o) = own { pts.push(o); } else if let Some(v) = vec_attr(w, &st, "v") { pts.push(v); }
        let best = pts.iter().filter(|p| p.len() == qc.len()).map(|p| dot(&match &bg { Some(b) => unit(&p.iter().zip(b).map(|(x, y)| x - y).collect::<Vec<_>>()), None => unit(p) }, &qc)).fold(f64::NEG_INFINITY, f64::max);
        if best.is_finite() { scored.push((e.clone(), best)); }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0));
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(ENT_K);
    // the evidence: each text that moved a hit entity (the ask left out) scores the sum over its sentences of (the entity's score x the move)
    let mut parts: Vec<(String, i64, f64)> = vec![];   // (text, sentence number, part) in the order of the pairs
    for (e, s) in &scored {
        let mut texts: Vec<String> = vec![];
        for m in list_of(w.attr(e, "mentioned_in")) { if let Some(t) = dget(&m, "text").and_then(|v| s_of(&v)) { if !texts.contains(&t) { texts.push(t); } } }
        for t in texts.into_iter().filter(|t| t != ask) {
            for r in list_of(w.attr(&t, "field_moves")) {
                if dget(&r, "e").and_then(|v| s_of(&v)).as_deref() != Some(e.as_str()) { continue; }
                let (Some(sn), Some(m)) = (dget(&r, "s").and_then(|v| f_of(&v)), dget(&r, "m").and_then(|v| f_of(&v))) else { continue };
                parts.push((t.clone(), sn as i64, s * m));
            }
        }
    }
    // per (text, sentence) the sum; per text the sum over its sentences and the sentence of the largest part (ties: the smaller number)
    let mut sents: Vec<((String, i64), f64)> = vec![];
    for (t, n, p) in parts { match sents.iter_mut().find(|x| x.0 == (t.clone(), n)) { Some(x) => x.1 += p, None => sents.push(((t, n), p)) } }
    let mut texts: Vec<(String, f64, i64, f64)> = vec![];   // (text, score, best sentence, its part)
    for ((t, n), p) in sents {
        match texts.iter_mut().find(|x| x.0 == t) {
            Some(x) => { x.1 += p; if p > x.3 || (p == x.3 && n < x.2) { x.2 = n; x.3 = p; } }
            None => texts.push((t, p, n, p)),
        }
    }
    let mut rows: Vec<(String, String, String, f64)> = vec![];   // (key, of, text, score)
    for (t, score, n, _) in texts {
        let Some((start, text)) = sentences(w, &t).get(n as usize).cloned() else { continue };
        rows.push((format!("{t}#{start}"), t, text, score));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    rows.into_iter().take(ENT_DEPTH).map(|(key, of, text, _)| Ballot { key, of, text, rank: None, sim: 0.0, ov: 0.0 }).collect()
}

// ---- the move-log voter (packs/movelog.c1f): the texts that held the moves of the things the ask mentions, rarer things weighing more ----
pub const ML_DEPTH: usize = 20;

/// The ballots of the move log for the ask. Each thing the ask mentions weighs log(N / the events holding it) (N = `MoveLog:all.n`, at least 1; a thing held by none or by all weighs nothing);
/// an event scores the sum of (that weight x the move it holds) over those things; the scores are divided by the top one; a top of 0 or less: no vote.
fn movelog_votes(w: &dyn World, ask: &str) -> Vec<Ballot> {
    let n = f_of(&w.attr("MoveLog:all", "n")).unwrap_or(0.0).max(1.0);
    let mut cues: Vec<(String, f64)> = vec![];   // (thing, weight)
    let mut hits: Vec<(String, f64)> = vec![];    // (event, weight x held move), in order
    for m in list_of(w.attr(ask, "mentions")).iter().filter_map(|m| s_of(m)) {
        let held = list_of(w.attr(&m, "ml_held_by"));
        let k = held.len() as f64;
        if k > 0.0 && k < n {
            let r = (n / k).ln();
            cues.push((m.clone(), r));
            for x in held { if let (Some(t), Some(h)) = (dget(&x, "t").and_then(|v| s_of(&v)), dget(&x, "h").and_then(|v| f_of(&v))) { hits.push((t, r * h)); } }
        }
    }
    let mut scores: Vec<(String, f64)> = vec![];
    for (t, p) in hits { if t == ask { continue; } match scores.iter_mut().find(|x| x.0 == t) { Some(x) => x.1 += p, None => scores.push((t, p)) } }
    scores.sort_by(|a, b| a.0.cmp(&b.0));
    scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if !scores.first().map_or(false, |x| x.1 > 0.0) { return vec![]; }
    scores.into_iter().take(ML_DEPTH).filter_map(|(t, _)| {
        let ss = sentences(w, &t);
        // the sentence that moved a cue the most (the first of equal moves), the first sentence when the text only holds its previous turn's move
        let mut best: Option<(f64, usize)> = None;
        for r in list_of(w.attr(&t, "field_moves")) {
            let (Some(e), Some(sn), Some(m)) = (dget(&r, "e").and_then(|v| s_of(&v)), dget(&r, "s").and_then(|v| f_of(&v)), dget(&r, "m").and_then(|v| f_of(&v))) else { continue };
            if cues.iter().any(|c| c.0 == e) && best.map_or(true, |b| m > b.0) { best = Some((m, sn as usize)); }
        }
        let (start, text) = ss.get(best.map_or(0, |b| b.1)).cloned()?;
        Some(Ballot { key: format!("{t}#{start}"), of: t, text, rank: None, sim: 0.0, ov: 0.0 })
    }).collect()
}

/// `recall(ask)`: the hits for the text `ask` (an eid), best first, as `{semtext, start, text, score, sim, overlap}`. The voters of the field (move log, entity recall) are in it.
pub fn run(a: &[V], w: &dyn World) -> Result<V, String> {
    let Some(ask) = a.first().and_then(s_of).filter(|_| a.len() == 1) else { return Err("recall(ask): the eid of a text".into()) };
    if crate::expr::nullish(&w.attr(&ask, "text")) { return Err(format!("recall: {ask} has no text")); }
    let pool = f_of(&dial(w, "pool")).unwrap_or(50.0) as i64;
    let epool = f_of(&dial(w, "entity_pool_max")).unwrap_or(24.0) as usize;
    let win = window(w, &ask);
    let cos = match query(w, &win) { Some(q) => cosine(w, &ask, &q, pool), None => vec![] };
    let edg = edge(w, &ask, &win, epool);
    let ent = match query(w, &win) { Some(q) => entity_votes(w, &ask, &q), None => vec![] };
    let d = Dials { depth: VOTE_DEPTH, edge_w: W_EDGE, cos_w: W_COSINE, ml_w: W_MOVELOG, ent_w: W_ENTITY, dup_share: f_of(&dial(w, "dup_share")).unwrap_or(0.8), rerank_top: 0 };
    let ml = movelog_votes(w, &ask);
    let voted = vote(&ask, &edg, &cos, &ml, &ent, &d);
    let rn = if matches!(dial(w, "rerank"), V::Bool(false)) { 0 } else { f_of(&dial(w, "rerank_top")).unwrap_or(20.0) as usize };
    let legacy = match dial(w, "weights") { V::Dict(ws) => ws.into_iter().find(|(k, _)| k == "legacy").map(|(_, v)| v), _ => None };
    let num = |k: &str| match &legacy { Some(V::Dict(l)) => l.iter().find(|(n, _)| n == k).and_then(|(_, v)| f_of(v)), _ => None };
    let ranked = match (num("bias"), num("sim"), num("inv_rank"), num("overlap")) {
        (Some(bias), Some(sim), Some(inv_rank), Some(overlap)) => rerank(&voted, &Weights { bias, sim, inv_rank, overlap }, rn),
        _ => voted,
    };
    Ok(V::List(merge(&ranked, d.dup_share).into_iter().map(|r| {
        let start = r.key.rsplit_once('#').and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0);
        V::Dict(vec![("semtext".into(), V::Str(r.of)), ("start".into(), V::Int(start)), ("text".into(), V::Str(r.text)), ("score".into(), V::Float(r.score)), ("sim".into(), V::Float(r.sim)), ("overlap".into(), V::Float(r.ov))])
    }).collect()))
}
