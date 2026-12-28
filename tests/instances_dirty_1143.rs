//! A cached getter that lists a class (`instances`) recalculates when a new member of that class arrives, whichever way it was made (#1143): written by `born` (the door), made by a setter's
//! constructor whose eid prefix IS the class, and made by a constructor whose eid prefix is NOT the class (`Chat:...` built as `Msg(...)`, stamped `parents: ['cls:msg']`: the kind mirror).
//! (membrane `IdeBoard.needs = [.. for m in instances('ChatMessage') ..]` stayed `[]` after a message arrived through `POST /membrane/chat/message`.)
mod common;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn tmpfile() -> String { std::env::temp_dir().join(format!("idirty-{}-{}.sqlite3", std::process::id(), common::unique())).to_string_lossy().to_string() }
const PACK: &str = "PACK idirty 1
PROP Msg.a: number
PROP chat.a: number
Msg.shown getter: this.eid
View.n getter: len(instances('Msg'))
View.ids getter: [m.eid for m in instances('Msg')]
Maker.go on-setter idirty:
  ALWAYS:
    Msg:own1 = Msg(a: 1)
Maker.go2 on-setter idirty:
  ALWAYS:
    Chat:mirror1 = Msg(a: 2)
";

fn host() -> Host {
    let mut o = Options::new(Some(tmpfile())); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("idirty", PACK).unwrap();
    h.rebuild();
    h.born("View:v", "View", props(json!({})), "person");
    h.born("Maker:m", "Maker", props(json!({})), "person");
    h.pump();
    h
}

#[test]
fn a_member_born_by_the_door_is_listed_at_once() {
    let h = host();
    assert_eq!(h.get("View:v", "n"), json!(0));
    h.born("Msg:door1", "Msg", props(json!({"a": 0})), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(1), "{:?}", h.get("View:v", "ids"));
}

#[test]
fn a_member_made_by_a_constructor_named_for_its_class_is_listed_at_once() {
    let h = host();
    assert_eq!(h.get("View:v", "n"), json!(0));
    h.write("Maker:m", "go", json!(1), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(1), "{:?}", h.get("View:v", "ids"));
}

#[test]
fn a_member_made_by_a_constructor_named_for_another_class_is_listed_at_once() {
    let h = host();
    assert_eq!(h.get("View:v", "n"), json!(0));
    h.write("Maker:m", "go2", json!(1), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(1), "{:?}", h.get("View:v", "ids"));
}

#[test]
fn a_member_whose_class_list_gains_the_kind_later_is_listed_at_once() {
    let h = host();
    h.born("Chat:late1", "Chat", props(json!({"a": 0})), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(0));
    h.write("Chat:late1", "parents", json!(["cls:chat", "cls:msg"]), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(1), "{:?}", h.get("View:v", "ids"));
    h.write("Chat:late1", "parents", json!(["cls:chat"]), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(0), "and it leaves the list when it loses the kind");
}

#[test]
fn a_member_born_by_the_door_with_a_kind_is_listed_at_once() {
    let h = host();
    h.born("Chat:door2", "Chat", props(json!({"a": 0, "parents": ["cls:chat", "cls:msg"]})), "person");
    h.pump();
    assert_eq!(h.get("View:v", "n"), json!(1), "{:?}", h.get("View:v", "ids"));
}
