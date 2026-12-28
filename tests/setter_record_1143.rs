//! THE SERIAL FRONTIER RECORDS WHAT EACH SETTER READ AND WROTE (docs/waves.md, sections 4 and 5c; build order step 2: "a frontier that runs serially but records read and write sets, then the
//! conflict check with the journal-equality test, and only then threads"). Recording is OFF by default and changes nothing: the same scenario with it on and off leaves the same state and the same journal.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn host(pack: &str, record: bool) -> Host {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("srec-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("rec", pack).unwrap();
    h.rebuild();
    h.set_record_setters(record);
    h
}
const PACK: &str = "PACK rec 1
PROP Other.echo: text
PROP Other.seen: text
PROP Thing.name: text
Thing.go on-setter put:
  WHEN this.go == True and this.name != None:
    this.note = this.name + '!'
    ('Other:o').seen = this.name
Thing.mode on-setter idle:
  WHEN this.mode == 'on' and this.name == 'never':
    this.note = 'unreachable'
Thing.note on-setter echo:
  WHEN this.note != None:
    ('Other:o').echo = this.note
";
fn scenario(h: &Host) {
    h.born("Other:o", "Other", props(json!({})), "person");
    h.born("Thing:a", "Thing", props(json!({"name": "x"})), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    h.write("Thing:a", "mode", json!("on"), "person");
    h.pump();
    h.write("Thing:a", "name", json!("y"), "person");
    h.write("Thing:a", "go", json!(false), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
}

#[test]
fn a_setter_record_names_what_it_read_and_what_it_wrote() {
    let h = host(PACK, true);
    h.born("Other:o", "Other", props(json!({})), "person");
    h.born("Thing:a", "Thing", props(json!({"name": "x"})), "person");
    let _ = h.take_setter_records();   // the births ran no setter of these
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    let recs = h.take_setter_records();
    let put = recs.iter().find(|r| r.name == "put").expect("the setter `put` ran");
    assert_eq!((put.eid.as_str(), put.trigger.as_str()), ("Thing:a", "go"));
    assert!(put.ran, "its WHEN held, it wrote");
    for r in [("Thing:a", "go"), ("Thing:a", "name")] { assert!(put.reads.contains(&(r.0.to_string(), r.1.to_string())), "it read {r:?}: {:?}", put.reads); }
    for w in [("Thing:a", "note"), ("Other:o", "seen")] { assert!(put.writes.contains(&(w.0.to_string(), w.1.to_string())), "it wrote {w:?}: {:?}", put.writes); }
    // the chain: `note` was written by `put`, so `echo` ran after it, reading `note` and writing `Other:o.echo`
    let echo = recs.iter().find(|r| r.name == "echo").expect("the setter `echo` ran for the note");
    assert!(echo.reads.contains(&("Thing:a".to_string(), "note".to_string())) && echo.writes.contains(&("Other:o".to_string(), "echo".to_string())), "{echo:?}");
    // records come in the order the setters ran
    let pos = |n: &str| recs.iter().position(|r| r.name == n).unwrap();
    assert!(pos("put") < pos("echo"), "put before echo: {:?}", recs.iter().map(|r| r.name.clone()).collect::<Vec<_>>());
}

#[test]
fn a_setter_whose_condition_is_false_still_records_what_its_condition_read_and_writes_nothing() {
    let h = host(PACK, true);
    h.born("Thing:a", "Thing", props(json!({"name": "x"})), "person");
    let _ = h.take_setter_records();
    h.write("Thing:a", "mode", json!("on"), "person");
    h.pump();
    let idle = h.take_setter_records().into_iter().find(|r| r.name == "idle").expect("`idle` was triggered by the write of mode");
    assert!(!idle.ran && idle.writes.is_empty(), "{idle:?}");
    assert!(idle.reads.contains(&("Thing:a".to_string(), "mode".to_string())) && idle.reads.contains(&("Thing:a".to_string(), "name".to_string())), "its WHEN read mode and name: {:?}", idle.reads);
}

#[test]
fn recording_is_off_by_default_and_records_nothing() {
    let h = host(PACK, false);
    scenario(&h);
    assert!(h.take_setter_records().is_empty());
}

#[test]
fn the_same_scenario_with_recording_on_leaves_the_same_state_and_the_same_journal() {
    let (off, on) = (host(PACK, false), host(PACK, true));
    scenario(&off);
    scenario(&on);
    assert_eq!(off.snapshot(), on.snapshot(), "the state is the same");
    // a journal line carries the wall clock of the run (`ts: 1795994175.7164`): two runs differ in it and in nothing else
    let strip = |h: &Host| h.journal().iter().map(|l| { let t = format!("{l:?}"); match t.find("ts: ") { Some(i) => { let rest = &t[i + 4..]; let end = rest.find(',').unwrap_or(0); format!("{}{}", &t[..i], &rest[end..]) } None => t } }).collect::<Vec<_>>();
    assert_eq!(strip(&off), strip(&on), "the journal is the same");
    assert!(!on.take_setter_records().is_empty(), "and the recording did record");
}

#[test]
fn a_record_says_which_round_phase_and_depth_of_the_cascade_it_ran_in() {
    // a frontier is the setters at one depth of one cascade (docs/waves.md, section 4): `put` is triggered by the outside write (depth 0), `echo` by the write `put` made (depth 1), in the same round and phase
    let h = host(PACK, true);
    h.born("Other:o", "Other", props(json!({})), "person");
    h.born("Thing:a", "Thing", props(json!({"name": "x"})), "person");
    let _ = h.take_setter_records();
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    let recs = h.take_setter_records();
    let put = recs.iter().find(|r| r.name == "put").unwrap();
    let echo = recs.iter().find(|r| r.name == "echo").unwrap();
    assert_eq!((put.depth, echo.depth), (0, 1), "echo is one step down the cascade: {recs:?}");
    assert_eq!((put.round, put.phase), (echo.round, echo.phase), "one round, one phase");
    // the next outside write is another round
    h.write("Thing:a", "go", json!(false), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    let later = h.take_setter_records();
    assert!(later.iter().all(|r| r.round > put.round), "later writes are later rounds: {later:?}");
}

#[test]
fn a_getter_record_says_its_level_how_many_of_that_level_were_dirty_and_how_long_it_took() {
    // three entities read one cell: a write to it dirties three getters of the same level; each compute is recorded, in the order they ran, with the count of its level still dirty when it was taken
    let h = host("PACK rec 1\nThing.d getter: ${'Cfg:main'}['v'] + 1\n", true);
    h.born("Cfg:main", "Cfg", props(json!({"v": 1})), "person");
    for i in 0..3 { h.born(&format!("Thing:{i}"), "Thing", props(json!({})), "person"); }
    h.pump();
    let _ = h.take_getter_records(); let _ = h.take_setter_records();
    h.write("Cfg:main", "v", json!(5), "person");
    h.pump();
    let gs = h.take_getter_records();
    let d: Vec<_> = gs.iter().filter(|g| g.prop == "d").collect();
    assert_eq!(d.len(), 3, "the three getters were computed: {gs:?}");
    assert_eq!(d.iter().map(|g| g.same_level).collect::<Vec<_>>(), vec![3, 2, 1], "the count of the level still dirty falls as they are taken: {d:?}");
    assert!(d.iter().all(|g| g.level == d[0].level && g.changed && g.cls == "Thing"), "{d:?}");
    let orders: Vec<u64> = d.iter().map(|g| g.order).collect();
    assert!(orders.windows(2).all(|w| w[0] < w[1]), "the order counter rises: {orders:?}");
    assert_eq!(h.get("Thing:0", "d"), json!(6), "and the values are right");
}
