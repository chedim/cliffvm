//! EXPORT (#1143): a pack names the classes it owns in its header, so who owns a class does not depend on the order the packs
//! are written or read. A class one pack exports belongs to it: another pack may declare on it only with `IMPORT <owner>`, and
//! two packs may not export the same class. `EXPORT` on a class the pack does not define is refused at parse. The storage mode
//! stays the owner's alone. docs/c1f-layers.md, "Header lines"; docs/cliffvm.md, "Storage modes".
use cliffvm::fields::Fields;
use cliffvm::syntax::parse_full;

fn fields() -> Fields { Fields::goalgraph() }

const OWN: &str = "PACK base 1\nEXPORT Light\nLight.level getter: 1\n";
const ALSO: &str = "PACK upper 1\nEXPORT Light\nLight.level getter: 2\n";

#[test]
fn export_is_a_header_line_and_names_a_class_the_pack_declares() {
    let p = parse_full("PACK p 1\nEXPORT Thing\nThing.a getter: 1\n").unwrap();
    assert_eq!(p.exports, vec!["Thing".to_string()]);
    let e = parse_full("PACK p 1\nEXPORT Thing\nOther.a getter: 1\n").unwrap_err();
    assert!(e.contains("EXPORT Thing") && e.contains("declares nothing"), "{e}");
    let e = parse_full("PACK p 1\nEXPORT\n").unwrap_err();
    assert!(e.contains("EXPORT needs a class name"), "{e}");
    let e = parse_full("PACK p 1\nEXPORT Thing Other\nThing.a getter: 1\n").unwrap_err();
    assert!(e.contains("one class per line"), "{e}");
    let e = parse_full("PACK p 1\nEXPORT Error\nError.a getter: 1\n").unwrap_err();
    assert!(e.contains("Error"), "{e}");
}

#[test]
fn an_exported_class_belongs_to_its_exporter_whatever_the_order_the_packs_are_loaded() {
    for order in [["base", "upper"], ["upper", "base"]] {
        let mut f = fields();
        let mut err = None;
        for n in order {
            let text = if n == "base" { OWN } else { ALSO };
            if let Err(e) = f.set_pack(n, text) { err = Some(e); }
        }
        assert!(f.pack_active("base"), "base owns Light in order {:?}", order);
        assert!(!f.pack_active("upper"), "upper exports a class base exports: {:?}", order);
        assert!(f.owns_class("Light"));
        if let Some(e) = err {
            assert!(e.contains("exports Light") && e.contains("belongs to pack base"), "{e}");
        }
    }
}

#[test]
fn an_export_wins_over_a_pack_that_declared_the_class_first() {
    let mut f = fields();
    f.set_pack("plain", "PACK plain 1\nLight.level getter: 0\n").unwrap();
    assert!(f.pack_active("plain"));
    f.set_pack("base", OWN).unwrap();
    assert!(f.pack_active("base"), "the explicit owner is the owner");
    assert!(!f.pack_active("plain"), "a pack that declared first but does not import the exporter gives the class up");
}

#[test]
fn an_importer_names_the_exporter_and_only_the_owner_declares_the_storage_mode() {
    let mut f = fields();
    f.set_pack("base", "PACK base 1\nEXPORT Light\nVIRTUAL Light\nLight.level getter: 1\n").unwrap();
    let e = f.set_pack("imp", "PACK imp 1\nLight.level getter: 2\n").unwrap_err();
    assert!(e.contains("belongs to pack base") && e.contains("IMPORT base"), "{e}");
    assert!(!f.pack_active("imp"));
    f.set_pack("imp", "PACK imp 1\nIMPORT base 1\nLight.level getter: 2\n").unwrap();
    assert!(f.pack_active("imp"), "the importer declares on the exported class with IMPORT");
    let e = f.set_pack("mode", "PACK mode 1\nIMPORT base 1\nVIRTUAL Light\nLight.other getter: 3\n").unwrap_err();
    assert!(e.contains("Light"), "an importer may not declare the owner's storage mode: {e}");
}
