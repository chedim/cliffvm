//! The native recall (docs/recall-tool.md in membrane): the vote, the rerank and the merge of near duplicates, the same numbers as the c1f pipeline
//! (`SemText.r_ballots` / `r_voted` / `r_ranked` / `r_kept`, membrane/packs/mentions.c1f).
use cliffvm::recall::{merge, rerank, vote, Ballot, Dials, Row, Weights};

fn lane(key: &str, of: &str, text: &str, rank: usize, sim: f64, ov: f64) -> Ballot { Ballot { key: key.into(), of: of.into(), text: text.into(), rank: Some(rank), sim, ov } }
fn voter(key: &str, of: &str, text: &str) -> Ballot { Ballot { key: key.into(), of: of.into(), text: text.into(), rank: None, sim: 0.0, ov: 0.0 } }
fn dials() -> Dials { Dials { depth: 20, edge_w: 0.125, cos_w: 0.125, ml_w: 2.0, ent_w: 0.75, dup_share: 0.8, rerank_top: 20 } }

#[test]
fn a_lane_row_earns_its_weight_times_depth_minus_place_plus_one_and_a_voter_row_depth_minus_its_index() {
    // edge lane: rank 1 -> 0.125 x 20; cosine lane: rank 2 -> 0.125 x 19; move log: index 0 -> 2 x 20; entity: index 1 -> 0.75 x 19
    let rows = vote("ask", &[lane("a#0", "a", "alpha", 1, 0.0, 0.5)], &[lane("b#0", "b", "beta", 2, 0.9, 0.0)], &[voter("c#0", "c", "gamma")], &[voter("x#0", "x", "x"), voter("d#0", "d", "delta")], &dials());
    let by = |k: &str| rows.iter().find(|r| r.key == k).unwrap().clone();
    assert_eq!(by("a#0").score, 0.125 * 20.0);
    assert_eq!(by("b#0").score, 0.125 * 19.0);
    assert_eq!(by("c#0").score, 2.0 * 20.0);
    assert_eq!(by("d#0").score, 0.75 * 19.0);
    assert_eq!((by("a#0").ov, by("b#0").sim), (0.5, 0.9));
}

#[test]
fn the_points_of_one_key_add_up_ties_go_by_key_and_the_ask_is_never_a_row() {
    let rows = vote("ask", &[lane("k#0", "k", "same", 1, 0.0, 0.0), lane("ask#0", "ask", "me", 2, 0.0, 0.0)], &[lane("k#0", "k", "same", 1, 0.5, 0.0)], &[], &[], &dials());
    assert_eq!(rows.len(), 1, "the ask is no row: {rows:?}");
    assert_eq!((rows[0].score, rows[0].sim), (0.125 * 20.0 * 2.0, 0.5), "edge + cosine on one key");
    let tie = vote("ask", &[lane("b#0", "b", "b", 1, 0.0, 0.0), lane("a#0", "a", "a", 1, 0.0, 0.0)], &[], &[], &[], &dials());
    assert_eq!(tie.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["a#0", "b#0"], "equal points: by key");
}

#[test]
fn a_lane_row_past_the_depth_is_a_hit_with_no_points_and_a_voters_row_past_it_is_no_hit() {
    let mut d = dials(); d.depth = 2;
    let rows = vote("ask", &[lane("a#0", "a", "a", 1, 0.0, 0.0), lane("b#0", "b", "b", 3, 0.0, 0.0)], &[], &[voter("c#0", "c", "c"), voter("d#0", "d", "d"), voter("e#0", "e", "e")], &[], &d);
    let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
    assert!(keys.contains(&"b#0") && !keys.contains(&"e#0"), "{keys:?}");
    assert_eq!(rows.iter().find(|r| r.key == "b#0").unwrap().score, 0.0);
}

fn row(key: &str, text: &str, sim: f64, ov: f64) -> Row { Row { key: key.into(), of: key.split('#').next().unwrap().into(), text: text.into(), score: 0.0, sim, ov } }
fn legacy() -> Weights { Weights { bias: -5.0278, sim: -0.1116, inv_rank: 2.3526, overlap: 0.7827 } }

#[test]
fn the_rerank_orders_the_first_rows_by_z_and_keeps_the_rest_after_them_in_their_voted_order() {
    // z = bias + sim x sim + inv_rank / place + overlap x ov, with the legacy weights: a (place 1) -2.675; b (place 2, ov 2) -2.286 wins; at ov 1 b is -3.069 and loses
    let voted = vec![row("a#0", "a", 0.0, 0.0), row("b#0", "b", 0.0, 2.0), row("c#0", "c", 0.0, 0.0)];
    let low = vec![row("a#0", "a", 0.0, 0.0), row("b#0", "b", 0.0, 1.0)];
    assert_eq!(rerank(&low, &legacy(), 2).iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["a#0", "b#0"], "the better place holds against a smaller overlap");
    let out = rerank(&voted, &legacy(), 2);
    assert_eq!(out.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["b#0", "a#0", "c#0"]);
    assert_eq!(rerank(&voted, &legacy(), 0).iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["a#0", "b#0", "c#0"], "rerank_top 0: the voted order");
}

#[test]
fn a_hit_is_dropped_when_the_shorter_sentence_shares_dup_share_of_its_words_with_a_better_one_that_was_kept() {
    let rows = vec![row("a#0", "the boat is called Mira.", 0.0, 0.0), row("b#0", "The boat is called Mira", 0.0, 0.0), row("c#0", "winter storage in March", 0.0, 0.0)];
    let kept = merge(&rows, 0.8);
    assert_eq!(kept.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["a#0", "c#0"], "b repeats a; c does not");
    // a dropped hit makes no duplicate of later ones: a ~ b ~ c with a and c unlike keeps a and c
    let chain = vec![row("a#0", "one two three four five", 0.0, 0.0), row("b#0", "two three four five six", 0.0, 0.0), row("c#0", "three four five six seven", 0.0, 0.0)];
    assert_eq!(merge(&chain, 0.8).iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["a#0", "c#0"]);
}
