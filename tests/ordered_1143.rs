//! `ordered(class, prop[, desc][, limit])` (docs/field-as-derivation.md): a hot primitive — the entities of a class, ordered by a
//! property, ascending or descending, cut to a limit. One call for the order a pack would otherwise sort for itself.
use cliffvm::fields::Fields;
use cliffvm::vm::Core;
use serde_json::{json, Value as J};

fn world() -> (Core, Fields) {
    let mut f = Fields::goalgraph();
    let pack = "PACK ord 1\nItem.sorted getter: [${e}['name'] for e in ordered('Item', 'r')]\nItem.desc getter: [${e}['name'] for e in ordered('Item', 'r', True)]\nItem.top getter: [${e}['name'] for e in ordered('Item', 'r', False, 1)]\n";
    f.set_pack("ord", pack).unwrap();
    let mut c = Core::new();
    for (k, r, n) in [("a", 2, "a"), ("b", 1, "b"), ("c", 3, "c")] {
        c.load(format!("Item:{k}"), "Item".into(), json!({"r": r, "name": n}).as_object().unwrap().clone(), None, 0.0);
    }
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f)
}

#[test]
fn ordered_lists_a_class_by_a_property() {
    let (c, _f) = world();
    let val = |eid: &str, p: &str| c.docs[eid].props.get(p).cloned().unwrap_or(J::Null);
    assert_eq!(val("Item:a", "sorted"), json!(["b", "a", "c"]), "ascending by r");
    assert_eq!(val("Item:a", "desc"), json!(["c", "a", "b"]), "descending by r");
    assert_eq!(val("Item:a", "top"), json!(["b"]), "the limit cuts to the first of the ascending order");
}

fn tagged() -> (Core, Fields) {
    let mut f = Fields::goalgraph();
    let pack = "PACK ord2 1\nItem.byx getter: [${e}['name'] for e in by_value('Item', 'tag', 'x')]\nItem.tally getter: count_by('Item', 'tag')\n";
    f.set_pack("ord2", pack).unwrap();
    let mut c = Core::new();
    for (k, tag, n) in [("a", "x", "a"), ("b", "y", "b"), ("c", "x", "c")] {
        c.load(format!("Item:{k}"), "Item".into(), json!({"tag": tag, "name": n}).as_object().unwrap().clone(), None, 0.0);
    }
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    (c, f)
}

#[test]
fn by_value_filters_a_class_by_a_property() {
    let (c, _f) = tagged();
    assert_eq!(c.docs["Item:a"].props.get("byx").cloned().unwrap_or(J::Null), json!(["a", "c"]));
}

#[test]
fn count_by_tallies_a_property() {
    let (c, _f) = tagged();
    assert_eq!(c.docs["Item:a"].props.get("tally").cloned().unwrap_or(J::Null), json!({"x": 2, "y": 1}));
}
