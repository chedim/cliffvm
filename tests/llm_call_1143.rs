//! `membrane::llm.call = {...}` on the native seat (#1143, operator 2026-11-27: "make llm.call a thin adapter"): a setter's write is the REQUEST of a model call. The engine queues it (`Fields.calls`),
//! the host turns each into an entity `LlmCall:<n>` (props: the call's own dict), and a pack that OWNS the class `LlmCall` does the calling and writes the receipt (behaviour is c1f, the host only
//! hands the request over). A seat with no such pack still refuses the write with a receipt that says so.
use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
const ASKER: &str = "Box.go on-setter ask:\n  ALWAYS:\n    membrane::llm.call = {'id': 'a', 'about': this.eid, 'prompt': 'say hi'}\n";

#[test]
fn a_pack_that_owns_llmcall_gets_an_entity_per_call() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("handler", &format!("PACK handler 1\nPROP Box.n: number\nLlmCall.kind getter: 'llm'\n{ASKER}")).unwrap();
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    let calls = h.eids_with_prefix("LlmCall:");
    assert_eq!(calls, vec!["LlmCall:1".to_string()], "one call, one entity");
    assert_eq!((h.get("LlmCall:1", "prompt"), h.get("LlmCall:1", "about"), h.get("LlmCall:1", "id")), (json!("say hi"), json!("Box:a"), json!("a")));
    // a second ask is the next call
    h.write("Box:a", "go", json!(2), "person");
    h.pump();
    assert_eq!(h.eids_with_prefix("LlmCall:").len(), 2, "{:?}", h.eids_with_prefix("LlmCall:"));
}

#[test]
fn a_seat_with_no_handler_still_refuses_the_write_and_says_so() {
    let mut o = Options::new(None); o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("nohandler", &format!("PACK nohandler 1\nPROP Box.n: number\n{ASKER}")).unwrap();
    h.born("Box:a", "Box", props(json!({"n": 1})), "person");
    h.write("Box:a", "go", json!(1), "person");
    h.pump();
    assert!(h.eids_with_prefix("LlmCall:").is_empty(), "nothing was queued");
    let r = h.get("Box:a", "refused").to_string();
    assert!(r.contains("llm.call") && r.contains("model-call"), "a receipt that says there is no handler: {r}");
}
