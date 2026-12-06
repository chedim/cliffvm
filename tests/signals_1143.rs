//! The uncovered getters (docs/field-as-derivation.md): the SINKS of the read graph — declared getters no other getter and no
//! setter reads. The reactive loop is to react to these (a derivation nothing consumes), replacing the raw change feed.
use cliffvm::fields::Fields;

#[test]
fn uncovered_getters_are_the_unread_sinks() {
    let mut f = Fields::goalgraph();
    let pack = "PACK u 1\nA.x getter: 1\nA.y getter: this.x\nA.z getter: 2\nA.q getter: 3\nA.w on-setter read_q:\n  this.p = this.q\n";
    f.set_pack("u", pack).unwrap();
    let u = f.uncovered_getters();
    assert!(u.contains(&("A".to_string(), "y".to_string())), "y reads x, nothing reads y: {u:?}");
    assert!(u.contains(&("A".to_string(), "z".to_string())), "nothing reads z: {u:?}");
    assert!(!u.contains(&("A".to_string(), "x".to_string())), "x is read by y: {u:?}");
    assert!(!u.contains(&("A".to_string(), "q".to_string())), "q is read by the setter (a setter covers too): {u:?}");
}

#[test]
fn a_getters_fallback_arm_does_not_cover_itself() {
    // `A.f getter: this.f` reads its own name (the fallback arm): that is not a reader, so f stays uncovered
    let mut f = Fields::goalgraph();
    f.set_pack("u", "PACK u 1\nA.f getter: this.f\n").unwrap();
    assert!(f.uncovered_getters().contains(&("A".to_string(), "f".to_string())));
}
