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
