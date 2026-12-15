//! `random()`: a draw in [0, 1) (#1143). The VM has no dice of its own otherwise; a setter that writes the draw journals it, so a replay reads the value back and never rolls again.
fn ev(src: &str) -> serde_json::Value {
    serde_json::from_str(&cliffvm::evaluate_json(src, "{}").unwrap()).unwrap()
}

#[test]
fn a_draw_is_a_float_in_zero_to_one_and_they_differ() {
    let xs: Vec<f64> = (0..2000).map(|_| ev("random()").as_f64().expect("a float")).collect();
    assert!(xs.iter().all(|x| (0.0..1.0).contains(x)), "every draw is in [0, 1)");
    let mean = xs.iter().sum::<f64>() / xs.len() as f64;
    assert!((0.45..0.55).contains(&mean), "uniform: the mean of 2000 draws is near 0.5, got {mean}");
    let mut s = xs.clone(); s.sort_by(|a, b| a.partial_cmp(b).unwrap()); s.dedup();
    assert!(s.len() > 1900, "the draws differ ({} distinct of 2000)", s.len());
}

#[test]
fn it_takes_no_arguments_and_a_weighted_pick_is_plain_c1f() {
    let m = format!("{:?}", cliffvm::evaluate_json("random(3)", "{}"));
    assert!(m.contains("random") && m.contains("argument"), "{m}");
    // a weighted pick by copies, as a setter would do it: ONE draw `u` (written, so journaled), then the first candidate whose cumulative weight passes u * total
    // (c1f has no sum, range or enumerate: the candidates carry their index and running total)
    let pick = "[c['i'] for c in cands if c['cum'] > u * total][0]";
    let mut hits = [0usize; 3];
    for _ in 0..1500 {
        let u = ev("random()").as_f64().unwrap();
        let env = serde_json::json!({"cands": [{"i": 0, "cum": 1}, {"i": 1, "cum": 3}, {"i": 2, "cum": 10}], "total": 10, "u": u});
        hits[ev_in(pick, env).as_u64().unwrap() as usize] += 1;
    }
    assert!(hits[2] > 900 && hits[0] < 300, "weights 1:2:7 over 1500 picks: {hits:?}");
}
fn ev_in(src: &str, env: serde_json::Value) -> serde_json::Value { serde_json::from_str(&cliffvm::evaluate_json(src, &env.to_string()).unwrap()).unwrap() }
