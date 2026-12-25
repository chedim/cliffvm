//! `exp(x)` (#1143, operator 2026-12-24: "add a native exp"): e to the x, the one builtin the voice head's softmax needs (`membrane/packs/voice_presence.c1f` stood in with (1 + x/8)^8).
//! The f64 exp rounded to f32, like `log`, so two devices whose math libraries differ in the last bits of an f64 give the same answer; an Error with its reason on anything that is not
//! a number or on a result that is not a finite f32 (the engine's number rule: no inf, no NaN); a very negative x is 0.0; one step.
use cliffvm::expr;
use serde_json::{json, Value as J};

fn ev(src: &str) -> Result<J, String> { cliffvm::evaluate_json(src, "{}").map(|s| serde_json::from_str(&s).unwrap()) }

#[test]
fn exp_is_e_to_the_x_rounded_to_f32() {
    assert_eq!(ev("exp(0)").unwrap(), json!(1.0));
    assert_eq!(ev("exp(1)").unwrap(), json!(1.0f64.exp() as f32 as f64));
    let e = ev("exp(1)").unwrap().as_f64().unwrap();
    assert!((e - std::f64::consts::E).abs() < 1e-6, "f32 precision: {e}");
    assert_eq!(ev("exp(-2.5)").unwrap(), json!((-2.5f64).exp() as f32 as f64));
    assert_eq!(ev("exp(log(7.0))").unwrap().as_f64().map(|x| (x - 7.0).abs() < 1e-4), Some(true));
}

#[test]
fn exp_of_a_very_large_x_is_an_error_and_of_a_very_small_x_is_zero_and_neither_hangs() {
    for src in ["exp(89)", "exp(710)", "exp(1000000)", "exp(1e300)"] {
        let e = ev(src).unwrap_err();
        assert!(e.contains("exp") && e.contains("large"), "{src}: {e}");
    }
    for src in ["exp(-104)", "exp(-1000)", "exp(-1e300)"] { assert_eq!(ev(src).unwrap(), json!(0.0), "{src}"); }
    assert!(ev("exp(88)").is_ok(), "the largest x whose f32 result is finite");
}

#[test]
fn exp_says_why_on_a_non_number() {
    for src in ["exp('e')", "exp([1])", "exp(True)"] {
        let e = ev(src).unwrap_err();
        assert!(e.contains("exp") && e.contains("number"), "{src}: {e}");
    }
    assert!(ev("exp()").unwrap_err().contains("exp"));
    assert!(ev("exp(1, 2)").unwrap_err().contains("exp"));
}

#[test]
fn exp_of_a_null_is_a_null_and_exp_is_reserved() {
    assert_eq!(ev("exp(None) == None").unwrap(), json!(true));
    assert!(expr::RESERVED.contains(&"exp"));
}

#[test]
fn exp_is_one_step() {
    let n = expr::parse("exp(x)").unwrap();
    let env = [("x".to_string(), expr::V::Int(2))].into_iter().collect();
    struct W; impl expr::World for W { fn attr(&self, _: &str, _: &str) -> expr::V { expr::V::None } }
    expr::set_eval_budget(Some(3));
    let r = expr::eval(&n, &env, &W);
    expr::set_eval_budget(None);
    assert!(r.is_ok(), "{r:?}");
}

#[test]
fn exp_is_typed_a_float() {
    use cliffvm::infer::infer_src;
    assert_eq!(infer_src("exp(n)", &[("n", "Int")]).unwrap().0, "Float");
    assert!(!infer_src("exp(t)", &[("t", "Text")]).unwrap().1.is_empty(), "a text is reported");
    assert!(!infer_src("exp(n, n)", &[("n", "Int")]).unwrap().1.is_empty(), "two arguments are reported");
}
