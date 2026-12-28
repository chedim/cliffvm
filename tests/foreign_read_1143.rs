//! A read of an entity another namespace owns reads the OWNER's value (#1143, operator 2026-11-28: the page's graph is part of the seat's graph). The engine names what the seat reads of other namespaces
//! (`Host::link_keys`: what a driver asks the owner for), and the driver feeds the owner's answers (`Host::feed_val`: the owner's value, a replica: RAM, inert). No entity and no property is made for a read.
use cliffvm::fields::LinkVal;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const PACK: &str = "PACK r 1\nPROP Box.n: number\nBox.view getter: ${'p7a1b2c3d::Shell:main'}['view']\nBox.count getter: ${'p7a1b2c3d::Shell:main'}['n']\nBox.why getter: str(why(${'p7a1b2c3d::Shell:main'}['view']))\n";

fn seat() -> Host { seat_with(true) }
fn seat_with(linked: bool) -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("r", PACK).unwrap();
    if linked { h.set_linked("p7a1b2c3d", true); }
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.pump();
    h
}

fn keys(h: &Host) -> Vec<(String, String)> { let mut k = h.link_keys(); k.sort(); k }
fn feed(h: &Host, eid: &str, v: J, rev: f64) { h.feed_val(eid, LinkVal::Props(props(v)), rev); }

#[test]
fn what_the_seat_reads_of_another_namespace_is_named_and_the_owners_answer_is_the_value() {
    let h = seat();
    assert_eq!(keys(&h), vec![("p7a1b2c3d::Shell:main".to_string(), "n".to_string()), ("p7a1b2c3d::Shell:main".to_string(), "parents".to_string()), ("p7a1b2c3d::Shell:main".to_string(), "view".to_string())], "what the seat reads of the owner, and its class list");
    assert!(h.get("Box:a", "why").is_null(), "until the owner answers it is pending: {}", h.get("Box:a", "why"));
    feed(&h, "p7a1b2c3d::Shell:main", json!({"view": "settings", "n": 3}), 1.0);
    assert_eq!(h.get("Box:a", "view"), json!("settings"), "the owner's value is what the seat reads");
    assert_eq!(h.get("Box:a", "count"), json!(3));
    feed(&h, "p7a1b2c3d::Shell:main", json!({"view": "chat"}), 2.0);
    assert_eq!(h.get("Box:a", "view"), json!("chat"), "the owner changes it: the next answer is the value");
}

#[test]
fn a_refused_or_gone_answer_of_the_owner_reads_as_such() {
    let h = seat();
    h.feed_val("p7a1b2c3d::Shell:main", LinkVal::Refused("refused: not replicated".into()), 1.0);
    assert!(h.get("Box:a", "why").as_str().unwrap_or("").contains("refused"), "{}", h.get("Box:a", "why"));
    h.feed_val("p7a1b2c3d::Shell:main", LinkVal::Gone, 2.0);
    assert!(h.get("Box:a", "why").as_str().unwrap_or("").contains("absent"), "{}", h.get("Box:a", "why"));
}

#[test]
fn the_entities_of_a_class_in_another_namespace_are_listed_by_asking_its_owner() {
    // `instances('<ns>::Class')` is the list the OWNER gives: it is asked as a read of the reserved id `<ns>::#list:<Class>` (prop `ids`), and the ids come back as the owner spells them, so each is an entity of that namespace
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("l", "PACK l 1\nPROP Box.n: number\nBox.shells getter: instances('p7a1b2c3d::Shell')\nBox.why getter: str(why(instances('p7a1b2c3d::Shell')))\n").unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.pump();
    assert_eq!(keys(&h), vec![("p7a1b2c3d::#list:Shell".to_string(), "ids".to_string())], "the list is asked of the owner");
    assert!(h.get("Box:a", "why").is_null(), "until the owner answers it is pending: {}", h.get("Box:a", "why"));
    feed(&h, "p7a1b2c3d::#list:Shell", json!({"ids": ["Shell:a", "Shell:b"]}), 1.0);
    assert_eq!(h.get("Box:a", "shells"), json!([{"$ref": "p7a1b2c3d::Shell:a"}, {"$ref": "p7a1b2c3d::Shell:b"}]), "the owner's list, each an entity of the owner's namespace");
    feed(&h, "p7a1b2c3d::#list:Shell", json!({"ids": ["Shell:a", "Shell:b", "Shell:c"]}), 2.0);
    assert_eq!(h.get("Box:a", "shells").as_array().map(|a| a.len()), Some(3), "the owner's list changes: the getter reads the new one");
}

#[test]
fn the_names_of_an_entity_of_another_namespace_are_what_its_owner_says() {
    // `meta('<ns>::Class:id')` is the owner's answer: asked as a read of the reserved id `<ns>::#meta:Class:id` (prop `meta`): the names of its properties, getters and setters
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("m", "PACK m 1\nPROP Box.n: number\nBox.m getter: meta('p7a1b2c3d::Shell:main')\nBox.why getter: str(why(meta('p7a1b2c3d::Shell:main')))\n").unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.pump();
    assert_eq!(keys(&h), vec![("p7a1b2c3d::#meta:Shell:main".to_string(), "meta".to_string())], "the names are asked of the owner");
    assert!(h.get("Box:a", "why").is_null(), "until the owner answers it is pending: {}", h.get("Box:a", "why"));
    let m = json!({"class": "Shell", "parents": ["Shell"], "properties": ["view", "open"], "getters": [], "setters": [{"prop": "view", "name": "shell-switch"}]});
    feed(&h, "p7a1b2c3d::#meta:Shell:main", json!({"meta": m.clone()}), 1.0);
    assert_eq!(h.get("Box:a", "m"), m, "the owner's names, as it gave them");
}

#[test]
fn a_read_of_a_namespace_nobody_is_linked_to_says_so_instead_of_waiting_for_ever() {
    // no link up: the read is `refused: <ns> is not connected` (a script waiting on a closed page must not wait for ever); when the link comes up the owner's value is read; when it goes, the read says so again
    let h = seat_with(false);
    assert!(h.get("Box:a", "why").as_str().unwrap_or("").contains("not connected"), "no link: {}", h.get("Box:a", "why"));
    h.set_linked("p7a1b2c3d", true);
    h.pump();
    feed(&h, "p7a1b2c3d::Shell:main", json!({"view": "chat", "n": 1}), 1.0);
    assert_eq!(h.get("Box:a", "view"), json!("chat"), "the link is up: the owner's value");
    h.set_linked("p7a1b2c3d", false);
    h.pump();
    assert!(h.get("Box:a", "why").as_str().unwrap_or("").contains("not connected"), "the link went: the read says so: {}", h.get("Box:a", "why"));
}

const WAIT_PACK: &str = "PACK w 1\nPROP Box.n: number\nBox.why getter: str(why(${'p7a1b2c3d::Shell:main'}['view']))\nBox.names getter: meta('p7a1b2c3d::Shell:main')['properties']\n";
fn waiting(pending_s: f64) -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("w", WAIT_PACK).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.set_pending_s(pending_s);
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.pump();
    h
}
fn after(h: &Host, secs: f64) { std::thread::sleep(std::time::Duration::from_secs_f64(secs)); h.pump(); }

#[test]
fn a_read_that_stays_pending_past_the_pending_time_reads_as_a_timeout_and_the_owners_value_replaces_it() {
    let h = waiting(0.05);
    assert!(h.get("Box:a", "why").is_null(), "{}", h.get("Box:a", "why"));
    after(&h, 0.15);
    let w = h.get("Box:a", "why");
    assert!(w.as_str().unwrap_or("").contains("timeout: p7a1b2c3d::Shell:main.view did not answer"), "{w}");
    feed(&h, "p7a1b2c3d::Shell:main", json!({"view": "chat"}), 1.0);
    assert_eq!(h.get("Box:a", "why"), json!("None"), "the owner's value replaces the timeout");
}

#[test]
fn an_owner_that_publishes_wait_s_is_given_that_long_for_its_entity() {
    let h = waiting(0.05);
    feed(&h, "p7a1b2c3d::Shell:main", json!({"wait_s": 60.0}), 1.0);   // the owner is alive and says its answer takes long
    after(&h, 0.15);
    assert!(h.get("Box:a", "why").is_null(), "{}", h.get("Box:a", "why"));
}

#[test]
fn the_owners_names_list_a_property_whose_value_has_not_come_yet() {
    let h = waiting(30.0);
    feed(&h, "p7a1b2c3d::#meta:Shell:main", json!({"meta": {"class": "Shell", "parents": ["Shell"], "properties": ["view", "n"], "getters": [], "setters": []}}), 1.0);
    feed(&h, "p7a1b2c3d::Shell:main", json!({"n": 3}), 1.0);
    assert_eq!(h.get("Box:a", "names"), json!(["view", "n"]), "the owner names `view`: it is on its way, and reads pending");
    assert!(h.get("Box:a", "why").is_null(), "{}", h.get("Box:a", "why"));
}

#[test]
fn a_read_refused_before_the_link_came_up_is_pending_again_once_it_is_up_not_refused_for_ever() {
    // the seat read the entity while its owner was still starting (`refused: <ns> is not connected`); the link comes up and the owner has not answered for that entity (a peer that restarted has no such node):
    // the read waits for its owner (pending), it does not keep saying the owner is not connected while `Vm.link` says up
    let h = seat_with(false);
    assert!(h.get("Box:a", "why").as_str().unwrap_or("").contains("not connected"), "no link: {}", h.get("Box:a", "why"));
    h.set_linked("p7a1b2c3d", true);
    h.pump();
    assert!(!h.get("Box:a", "why").as_str().unwrap_or("").contains("not connected"), "the link is up: {}", h.get("Box:a", "why"));
}
