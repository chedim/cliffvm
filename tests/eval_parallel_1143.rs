//! PARALLEL GETTERS GIVE THE SERIAL ENGINE'S RESULT (docs/waves.md, 5e and section 4: "the result must equal the serial engine's, and that is a test: run both engines on the same journals and require identical state").
//! A scenario with batches of independent getters, getters that read one another, and setters that a getter's value fires and that write a cell other getters read (so an evaluation made ahead goes stale) runs on the serial
//! engine and on engines with several threads; after EVERY step the state and the journal are the same. `parallel_stats` shows that evaluations were really made ahead and used, and that some were dropped as stale.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }

const PACK: &str = "PACK par 1
PROP Log.last: text
PROP Log.n: number
PROP Cfg.base: number
PROP Item.k: number
Item.v getter: ${'Cfg:main'}['base'] * 2 + this.k
Item.w getter: this.v + 1
Item.size getter: len(str(this.w))
Item.flag getter: this.w > 60
Item.flag on-setter note:
  WHEN this.flag == True:
    ('Log:all').n = (${'Log:all'}['n'] or 0) + 1
    ('Log:all').last = this.eid
Item.seen getter: ${'Log:all'}['n']
Item.peer getter: ${'Item:' + str(this.k + 1)}['w'] if this.k < 40 else None
Item.both getter: this.w + (this.peer or 0) + (this.seen or 0)
Group.total getter: len(instances('Item'))
Group.sum getter: fold([${i}['w'] for i in instances('Item')], 0)
";

fn host(threads: usize) -> Host {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("par-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("par", PACK).unwrap();
    h.rebuild();
    h.set_getter_threads(threads, 0);   // min_us 0: every batch is worth the threads, so the test exercises them
    h
}
fn strip(h: &Host) -> Vec<String> {
    h.journal().iter().map(|l| { let t = format!("{l:?}"); match t.find("ts: ") { Some(i) => { let rest = &t[i + 4..]; let end = rest.find(',').unwrap_or(0); format!("{}{}", &t[..i], &rest[end..]) } None => t } }).collect()
}
/// the same steps on every host; after each one the hosts must agree
fn scenario(hs: &[&Host]) {
    let same = |what: &str| {
        let base = hs[0].snapshot();
        for (i, h) in hs.iter().enumerate().skip(1) { assert_eq!(base, h.snapshot(), "{what}: host {i} differs from the serial one"); }
    };
    for h in hs { h.born("Cfg:main", "Cfg", props(json!({"base": 1})), "person"); h.born("Log:all", "Log", props(json!({})), "person"); h.born("Group:g", "Group", props(json!({})), "person"); h.pump(); }
    same("the first births");
    for k in 0..45 { for h in hs { h.born(&format!("Item:{k}"), "Item", props(json!({"k": k})), "person"); } if k % 9 == 0 { for h in hs { h.pump(); } same(&format!("after item {k}")); } }
    for h in hs { h.pump(); }
    same("all items born");
    for base in [2, 5, 9, 20, 3] { for h in hs { h.write("Cfg:main", "base", json!(base), "person"); h.pump(); } same(&format!("base {base}")); }
    for k in [3, 17, 41] { for h in hs { h.write(&format!("Item:{k}"), "k", json!(k + 100), "person"); h.pump(); } same(&format!("item {k} moved")); }
}

#[test]
fn two_three_and_eight_threads_leave_the_serial_engines_state_and_journal_after_every_step() {
    let (serial, t2, t3, t8) = (host(1), host(2), host(3), host(8));
    scenario(&[&serial, &t2, &t3, &t8]);
    let js = strip(&serial);
    for (n, h) in [(2, &t2), (3, &t3), (8, &t8)] { assert_eq!(js, strip(h), "{n} threads: the journal is the serial one"); }
    let (made, used, dropped) = t8.parallel_stats();
    eprintln!("PARALLEL 8 threads: evaluations made ahead {made}, used {used}, dropped as stale {dropped}");
    assert!(made > 0 && used > 0, "evaluations were made ahead and used: {made} {used}");
    assert!(dropped > 0, "and some went stale and were evaluated again: {dropped}");
    assert_eq!(serial.parallel_stats(), (0, 0, 0), "the serial engine makes none");
}

#[test]
fn the_same_parallel_run_twice_gives_the_same_result() {
    let (a, b) = (host(4), host(4));
    scenario(&[&a, &b]);
    assert_eq!(strip(&a), strip(&b));
}
