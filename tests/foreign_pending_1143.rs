//! A read of another graph's entity ends with the OWNER's answer (#1143, docs/entity-api.md rule 8: all entities equal, no class or namespace named in a rule). A getter that is
//! waiting for a foreign value (it reads `pending`) holds nothing and answers nothing: when the owner's value arrives it is read again, and what depends on it (a setter, a door's
//! reply) runs then. Nobody is told `pending ... ask again`; the owner's pending time (the fact `pending_s`, unset = none) is the only bound, after which the read says `refused: timeout`.
use cliffvm::fields::LinkVal;
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
// `reply` holds (null) while the foreign meta is pending, as the door's `mc_r_text` does; the setter on it is the door's answer
const PACK: &str = "PACK fp 1
PROP Box.vanswered: text
PROP Box.answered: text
PROP Box.spec: text
PROP Box.go: bool
Box.target getter: str(this.spec)
Box.names getter: meta(this.target) if this.go == True else None
Box.view getter: ${this.target}['view'] if this.go == True else None
Box.reply getter:
  WHEN this.go != True: None
  ELSE WHEN this.names == None and startswith(str(why(this.names)), 'pending'): None
  ELSE WHEN this.names == None: 'no answer: ' + str(why(this.names))
  ELSE: 'names: ' + str(this.names['class'])
Box.reply on-setter answer:
  WHEN this.reply != None:
    this.answered = this.reply
Box.vreply getter: ('seen ' + str(this.view)) if this.go == True and this.view != None else None
Box.vreply on-setter vanswer:
  WHEN this.vreply != None:
    this.vanswered = this.vreply
";

fn seat() -> Host {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("fp", PACK).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Box:a", "Box", props(json!({"spec": "p7a1b2c3d::Shell:main"})), "person");
    h.pump();
    h
}

#[test]
fn a_reply_that_waits_for_a_foreign_meta_is_made_when_the_owner_answers() {
    let h = seat();
    h.write("Box:a", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "answered"), J::Null, "the owner has not answered: nothing is said, not even `pending`");
    let m = json!({"class": "Shell", "parents": ["Shell"], "properties": ["view"], "getters": [], "setters": []});
    h.feed_val("p7a1b2c3d::#meta:Shell:main", LinkVal::Props(props(json!({"meta": m}))), 1.0);
    h.pump();
    assert_eq!(h.get("Box:a", "answered"), json!("names: Shell"), "the owner's answer is what the reply is made of");
}

#[test]
fn a_reply_that_waits_for_a_foreign_value_is_made_when_the_owner_answers() {
    let h = seat();
    h.write("Box:a", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Box:a", "vanswered"), J::Null);
    h.feed_val("p7a1b2c3d::Shell:main", LinkVal::Props(props(json!({"view": "chat"}))), 1.0);
    h.pump();
    assert_eq!(h.get("Box:a", "vanswered"), json!("seen chat"));
}

#[test]
fn a_foreign_read_that_the_owner_never_answers_ends_with_the_timeout_not_with_pending() {
    let h = seat();
    h.set_pending_s(0.0);
    h.write("Box:a", "go", json!(true), "person");
    for _ in 0..5 { h.pump(); }
    let a = h.get("Box:a", "answered");
    assert!(a.as_str().map_or(false, |s| s.contains("timeout")), "the bound is the host's pending time: {a}");
}

// the door's own chain for `entity_read` (membrane door_tools.c1f), minus the tool plumbing: a spec that names a foreign entity, its meta, a reply that is held while the meta is pending
const DOOR: &str = "PACK fd 1
PROP Req.respond: object
PROP Req.args: object
PROP Req.tool: text
Req.spec getter: strip(str(${this.args}['spec'] or ''))
Req.id getter: str(${this.spec}['eid']) if ${this.spec}['eid'] != None else this.spec
Req.meta getter: meta(this.id) if this.tool == 'entity_read' else None
Req.names getter: [str(n) for n in ${this.args}['props']] if ${this.args}['props'] is List else []
Req.lines getter: [(n + ' = null: ' + str(why(${this.id}[n]))) if ${this.id}[n] == None else (n + ' = ' + str(${this.id}[n])) for n in this.names]
Req.text getter:
  WHEN this.tool != 'entity_read': None
  ELSE WHEN this.meta == None and startswith(str(why(this.meta)), 'pending'): None
  ELSE WHEN this.meta == None and (why(this.meta) is Absent): 'no such entity: ' + this.spec
  ELSE WHEN this.meta == None: None
  ELSE WHEN len(this.names) > 0: this.id + '\\n' + join(this.lines, '\\n')
  ELSE: this.id + ' ' + str(this.meta['class'])
Req.call getter: {'text': this.text} if this.text != None else None
Req.call on-setter answer:
  WHEN this.call != None:
    this.respond = this.call
";

#[test]
fn the_doors_entity_read_of_a_foreign_entity_is_answered_when_the_owner_answers() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("fd", DOOR).unwrap();
    h.set_linked("p7a1b2c3d", true);
    h.born("Req:r", "Req", props(json!({"tool": "entity_read", "args": {"spec": "p7a1b2c3d::Shell:main", "props": ["view"]}})), "person");
    for _ in 0..3 { h.pump(); }
    assert_eq!(h.get("Req:r", "respond"), J::Null, "no answer before the owner's");
    let m = json!({"class": "Shell", "parents": ["Shell"], "properties": ["view"], "getters": [], "setters": []});
    h.feed_val("p7a1b2c3d::#meta:Shell:main", LinkVal::Props(props(json!({"meta": m}))), 1.0);
    for _ in 0..3 { h.pump(); }
    assert_eq!(h.get("Req:r", "respond"), J::Null, "the names are in, the value of `view` is not: a getter that turns a pending read into text is itself pending, so the reply waits for the owner");
    h.feed_val("p7a1b2c3d::Shell:main", LinkVal::Props(props(json!({"view": "chat"}))), 2.0);
    for _ in 0..3 { h.pump(); }
    assert_eq!(h.get("Req:r", "respond")["text"], json!("p7a1b2c3d::Shell:main\nview = chat"), "the reply is made of the owner's answers");
}

#[test]
fn with_no_pending_time_set_a_read_waits_for_its_owner_for_ever() {
    let h = seat();   // `pending_s` is the owner's fact: unset, nothing times a pending read out
    h.write("Box:a", "go", json!(true), "person");
    for _ in 0..5 { h.pump(); std::thread::sleep(std::time::Duration::from_millis(20)); }
    assert_eq!(h.get("Box:a", "answered"), J::Null);
}
