//! A value a PEER pushes onto its own entity (`LinkVal::Props`, what `graphlink-hass` does for a sensor) is a change in the feed (#1143): `changes(since)` has the row
//! `{seq, eid, prop, new, by}` with `by` the peer's namespace. The seat's own write to a peer is the setter's row (its `by` is the writer), and a push that carries the
//! value the entity already has is no row.
use cliffvm::fields::LinkVal;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

const PACK: &str = "PACK pc 1
PROP Q.cursor: number
Q.read getter: changes(this.cursor)
";

fn seat() -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("pc", PACK).unwrap();
    h.set_linked("hass", true);
    h.born("Q:q", "Q", props(json!({})), "person");
    h.pump();
    h
}

fn rows(h: &Host, since: i64) -> Vec<J> {
    h.write("Q:q", "cursor", json!(since), "person");
    h.get("Q:q", "read")["rows"].as_array().cloned().unwrap_or_default()
}
fn of<'a>(rows: &'a [J], eid: &str, prop: &str) -> Vec<&'a J> { rows.iter().filter(|r| r["eid"] == eid && r["prop"] == prop).collect() }

#[test]
fn a_value_a_peer_pushes_is_a_change_by_the_peer() {
    let h = seat();
    h.feed_val("hass::Sensor:kitchen", LinkVal::Props(props(json!({"state": "21.5"}))), 1.0);
    h.pump();
    let r = rows(&h, 0);
    let got = of(&r, "hass::Sensor:kitchen", "state");
    assert_eq!(got.len(), 1, "the pushed value is one row: {r:?}");
    assert_eq!(got[0]["new"], json!("21.5"));
    assert_eq!(got[0]["by"], json!("hass"), "by names the peer's namespace");
    assert!(got[0]["seq"].as_i64().unwrap() > 0);
}

#[test]
fn a_push_of_the_value_the_entity_has_is_no_change() {
    let h = seat();
    h.feed_val("hass::Sensor:kitchen", LinkVal::Props(props(json!({"state": "21.5"}))), 1.0);
    h.pump();
    let head = h.get("Q:q", "read")["head"].as_i64().unwrap_or(0);
    let head = if head == 0 { rows(&h, 0); h.get("Q:q", "read")["head"].as_i64().unwrap() } else { head };
    h.feed_val("hass::Sensor:kitchen", LinkVal::Props(props(json!({"state": "21.5"}))), 2.0);
    h.pump();
    assert!(of(&rows(&h, head), "hass::Sensor:kitchen", "state").is_empty(), "the same value again is no row");
    h.feed_val("hass::Sensor:kitchen", LinkVal::Props(props(json!({"state": "22"}))), 3.0);
    h.pump();
    let r = rows(&h, head);
    let got = of(&r, "hass::Sensor:kitchen", "state");
    assert_eq!(got.len(), 1, "a new value is one row: {r:?}");
    assert_eq!(got[0]["new"], json!("22"));
}
