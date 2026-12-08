//! The closure rule, REMOVE side (docs/field-as-derivation.md): a definition other getters read may not be unloaded on its own —
//! the engine REFUSES and reports the transitive dependents (`Fields::pack_dependents`); it never cascades. The reverse of the
//! read graph (`infer::getter_reads`, the same reads that order getters). The ADD side (park + request the missing definition)
//! lands in a later slice.
use cliffvm::fields::Fields;

fn world(packs: &[(&str, &str)]) -> Fields {
    let mut f = Fields::goalgraph();
    for (n, t) in packs { f.set_pack(n, t).unwrap_or_else(|e| panic!("{n}: {e}")); }
    f
}

#[test]
fn removing_a_pack_reports_the_getters_that_read_it_transitively() {
    let base = "PACK base 1\nVIRTUAL C\nC.a getter: 1\n";
    let mid = "PACK mid 1\nIMPORT base 1\nC.b getter: this.a\n";
    let top = "PACK top 1\nIMPORT base 1\nC.c getter: this.b\n";
    let f = world(&[("base", base), ("mid", mid), ("top", top)]);
    assert_eq!(f.pack_dependents("base"), vec!["C.b".to_string(), "C.c".to_string()], "a direct reader and a reader of a reader");
    assert!(f.pack_dependents("mid").contains(&"C.c".to_string()), "mid is read by top");
    assert_eq!(f.pack_dependents("top"), Vec::<String>::new(), "nothing reads what top defines");
}

#[test]
fn a_read_of_a_plain_property_is_not_a_dependent() {
    // C.b reads C.n: a plain property, no getter named n anywhere — so base's getter C.a has no dependents
    let base = "PACK base 1\nVIRTUAL C\nC.a getter: 1\n";
    let top = "PACK top 1\nIMPORT base 1\nC.b getter: this.n\n";
    let f = world(&[("base", base), ("top", top)]);
    assert_eq!(f.pack_dependents("base"), Vec::<String>::new());
}

#[test]
fn a_pack_with_no_getters_has_no_dependents() {
    let base = "PACK base 1\nVIRTUAL C\nC.a getter: 1\n";
    let other = "PACK other 1\nVIRTUAL D\nD.k getter: 2\n";
    let f = world(&[("base", base), ("other", other)]);
    assert_eq!(f.pack_dependents("other"), Vec::<String>::new());
}

#[test]
fn reloading_a_pack_reports_the_getters_its_new_text_would_orphan() {
    let base = "PACK base 1\nVIRTUAL C\nC.a getter: 1\n";
    let top = "PACK top 1\nIMPORT base 1\nC.b getter: this.a\n";
    let f = world(&[("base", base), ("top", top)]);
    // the new base text DROPS C.a: C.b reads it → refused
    assert_eq!(f.reload_dependents("base", "PACK base 1\nVIRTUAL C\n"), vec!["C.b".to_string()]);
    // a text that keeps C.a is fine
    assert_eq!(f.reload_dependents("base", "PACK base 1\nVIRTUAL C\nC.a getter: 2\n"), Vec::<String>::new());
    // a text that does not parse is left to set_pack to refuse
    assert_eq!(f.reload_dependents("base", "not a pack"), Vec::<String>::new());
}

// ---- the ADD side (derive mode): a getter reading a name no getter defines is refused with the name ----

#[test]
fn under_derivation_a_pack_reading_an_undefined_getter_is_parked_then_activates() {
    let mut f = Fields::goalgraph();
    f.set_derivation(true);
    let err = f.set_pack("top", "PACK top 1\nD.b getter: C:x.a\n").unwrap_err();
    assert!(err.contains("C.a"), "the missing getter is named: {err}");
    assert!(f.has_pack("top") && !f.pack_active("top"), "the pack is parked, not dropped");
    // another pack defines a getter `a`: compose re-runs and the parked pack auto-activates
    f.set_pack("base", "PACK base 1\nC.a getter: 1\n").unwrap();
    assert!(f.pack_active("top"), "the parked pack auto-activates once the getter arrives");
}

#[test]
fn without_derivation_a_getter_may_read_any_name() {
    let mut f = Fields::goalgraph();
    f.set_pack("top", "PACK top 1\nVIRTUAL C\nC.b getter: this.a\n").unwrap();
}

#[test]
fn vm_provided_metadata_is_not_an_undefined_getter() {
    // eid/cls/parents/updated/born_by are the VM's: a getter reading them is not refused under derivation
    let mut f = Fields::goalgraph();
    f.set_derivation(true);
    f.set_pack("e", "PACK e 1\nVIRTUAL C\nC.kind getter: this.parents\nC.id getter: this.eid\nC.when getter: this.updated\n").unwrap();
}

#[test]
fn an_engine_provided_name_is_not_an_undefined_getter() {
    // the engine provides some names (driver/host outputs over ports): a getter reading one is not refused
    let mut f = Fields::goalgraph();
    f.set_derivation(true);
    f.register_engine_prop("run_result");
    f.set_pack("p", "PACK p 1\nVIRTUAL C\nC.out getter: this.run_result\n").unwrap();
}

#[test]
fn under_derivation_a_pack_writing_an_undefined_prop_is_parked() {
    let mut f = Fields::goalgraph();
    f.set_derivation(true);
    let err = f.set_pack("t", "PACK t 1\nVIRTUAL C\nC.x on-setter s:\n  this.y = 7\n").unwrap_err();
    assert!(err.contains("C.y") || err.contains("y"), "the missing write target is named: {err}");
    assert!(f.has_pack("t") && !f.pack_active("t"), "parked, not dropped");
}

#[test]
fn the_builtin_goalgraph_pack_is_exempt_from_the_write_side_closure() {
    // translate::GOALGRAPH_CH is built into Fields::goalgraph (the engine's own pack): the closure must not park it
    let mut f = Fields::goalgraph();
    f.set_derivation(true);
    f.set_pack("noop", "PACK noop 1\nVIRTUAL Noop\nNoop.x getter: 1\n").unwrap();   // triggers compose
    assert!(f.pack_active("goalgraph"), "the built-in goalgraph is a boot pack and stays active under derivation");
}
