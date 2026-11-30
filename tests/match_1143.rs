//! `match` (#1143, operator 2026-11-29): a Cypher-shaped pattern as a c1f expression. `match (a:Task)-[:after]->(b:Task) where b.state == 'open' return a.name, b.name order by a.name limit 5`
//! reads the graph the getters read (so a getter that uses it follows its inputs), and gives a list: the values of ONE return item, or the dicts of several. It is built from reads the language has
//! (`instances`, a property, `referencing`, `is`): no new read, no new mechanism in the engine.
use cliffvm::fields::Fields;
use cliffvm::vm::{Core, Host};
use serde_json::{json, Value as J};

struct H;
impl Host for H {
    fn resolve(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn resolve_exact(&self, s: &str) -> Option<String> { Some(s.to_string()) }
    fn dispatch(&self, _: &str, _: &str) -> Option<String> { None }
    fn vel(&self, _: &str, _: f64, _: f64) -> bool { false }
    fn align(&self, _: &str, _: f64) -> bool { false }
    fn live(&self, _: &str, _: bool) -> Option<String> { None }
}

fn world() -> Core {
    let mut c = Core::new();
    let rows = [
        ("Task:a", "Task", json!({"name": "write", "n": 3, "state": "open", "after": ["Task:b", "Task:c"]})),
        ("Task:b", "Task", json!({"name": "test", "n": 2, "state": "done", "after": ["Task:c"]})),
        ("Task:c", "Task", json!({"name": "ship", "n": 1, "state": "open", "after": []})),
        ("Note:x", "Note", json!({"name": "memo", "about": "Task:a"})),
    ];
    for (e, cls, p) in rows { c.load(e.into(), cls.into(), p.as_object().unwrap().clone(), None, 0.0); }
    c
}
fn read(c: &mut Core, src: &str) -> J { c.eval_traced(src, &[], &[], None, "test").0.unwrap_or_else(|e| json!({"error": e})) }

#[test]
fn one_node_with_a_label_lists_the_entities_of_the_class_in_id_order() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) return t.name"), json!(["write", "test", "ship"]));
}

#[test]
fn where_filters_and_the_keywords_are_not_case_sensitive() {
    let mut c = world();
    assert_eq!(read(&mut c, "MATCH (t:Task) WHERE t.state == 'open' and t.n > 1 RETURN t.name"), json!(["write"]));
}

#[test]
fn an_edge_follows_a_property_that_holds_entities_and_two_return_items_make_dicts() {
    let mut c = world();
    assert_eq!(
        read(&mut c, "match (a:Task)-[:after]->(b:Task) where b.state == 'open' return a.name, b.name as next"),
        json!([{"a.name": "write", "next": "ship"}, {"a.name": "test", "next": "ship"}]));
}

#[test]
fn an_edge_can_be_followed_backwards() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (b:Task)<-[:after]-(a) where b.name == 'ship' return a.name"), json!(["write", "test"]));
    assert_eq!(read(&mut c, "match (t:Task)<-[:about]-(n:Note) return n.name"), json!(["memo"]));
}

#[test]
fn the_label_of_a_reached_node_filters_it() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (n:Note)-[:about]->(t:Task) return t.name"), json!(["write"]));
    assert_eq!(read(&mut c, "match (n:Note)-[:about]->(t:Note) return t.name"), json!([]));
}

#[test]
fn order_by_skip_and_limit_come_after_the_rows_are_made() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) return t.name order by t.n"), json!(["ship", "test", "write"]));
    assert_eq!(read(&mut c, "match (t:Task) return t.name order by t.n desc limit 2"), json!(["write", "test"]));
    assert_eq!(read(&mut c, "match (t:Task) return t.name order by t.n skip 1 limit 1"), json!(["test"]));
}

#[test]
fn returning_a_variable_gives_the_entity_and_distinct_drops_repeats() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (a:Task)-[:after]->(b) return b"), json!([{"$ref": "Task:b"}, {"$ref": "Task:c"}, {"$ref": "Task:c"}]));
    assert_eq!(read(&mut c, "match (a:Task)-[:after]->(b) return distinct b"), json!([{"$ref": "Task:b"}, {"$ref": "Task:c"}]));
}

#[test]
fn a_match_is_an_expression_so_it_sits_inside_one() {
    let mut c = world();
    assert_eq!(read(&mut c, "len(match (t:Task) return t)"), json!(3));
    assert_eq!(read(&mut c, "[n for n in match (t:Task) where t.n > 1 return t.name]"), json!(["write", "test"]));
}

#[test]
fn a_pattern_that_cannot_be_read_says_why() {
    let mut c = world();
    let mut e = |s: &str| read(&mut c, s)["error"].as_str().unwrap_or("").to_string();
    assert!(e("match (a)-[:after]->(b) return a").contains("class"), "the first node needs a label");
    assert!(e("match (a:Task)-[:after]->(a) return a").contains("twice"), "a name is bound once");
    assert!(e("match (a:Task) return").contains("return"), "a return item is needed");
    assert!(e("match (a:Task)-[after]->(b) return a").contains("[:"), "an edge is `[:property]`");
}

#[test]
fn a_getter_that_matches_follows_its_inputs() {
    let mut f = Fields::goalgraph();
    f.set_pack("m1", "PACK m1 1\nBoard.open getter: match (t:Task) where t.state == 'open' return t.name\n").unwrap();
    let mut c = world();
    c.load("Board:b".into(), "Board".into(), json!({}).as_object().unwrap().clone(), None, 0.0);
    c.set_lazy(f.lazy_handle());
    let mut seq = 0;
    f.rebuild(&mut c, 1.0, &mut seq);
    assert_eq!(c.docs["Board:b"].props.get("open"), Some(&json!(["write", "ship"])));
    let w = cliffvm::vm::Write { eid: "Task:b".into(), prop: "state".into(), new: json!("open"), old: json!("done"), writer: "person".into(), chain: json!({}), seq: { seq += 1; seq } };
    c.hear(w.clone(), None, 2.0);
    f.react(&mut c, &H, w, 2.0, &mut seq);
    f.settle(&mut c, &H, 2.0, &mut seq);
    assert_eq!(c.docs["Board:b"].props.get("open"), Some(&json!(["write", "test", "ship"])), "a changed property reaches the getter");
}

// ---- Memo's asks (2026-11-30): aggregates, text predicates, Cypher's literals, plainer errors -------------------------------------------------------------------------------------------------------

#[test]
fn count_sum_avg_min_max_and_collect_aggregate_the_rows_and_the_other_items_are_the_groups() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) return count(t)"), json!([3]));
    assert_eq!(read(&mut c, "match (t:Task) return count(*) as n"), json!([3]));
    assert_eq!(read(&mut c, "match (t:Task) return sum(t.n) as s, avg(t.n) as a, min(t.n) as lo, max(t.n) as hi"), json!([{"s": 6, "a": 2.0, "lo": 1, "hi": 3}]));
    assert_eq!(read(&mut c, "match (t:Task) return collect(t.name) as names"), json!([["write", "test", "ship"]]));
    assert_eq!(read(&mut c, "match (t:Task) return t.state, count(t) as n order by n desc"), json!([{"t.state": "open", "n": 2}, {"t.state": "done", "n": 1}]));
    assert_eq!(read(&mut c, "match (a:Task)-[:after]->(b) return count(distinct b) as n"), json!([2]));
}

#[test]
fn an_aggregate_over_no_rows_is_one_row_when_there_is_no_group_and_none_when_there_is() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) where t.n > 99 return count(t) as n, sum(t.n) as s, collect(t.name) as c"), json!([{"n": 0, "s": 0, "c": []}]));
    assert_eq!(read(&mut c, "match (t:Task) where t.n > 99 return t.state, count(t) as n"), json!([]));
}

#[test]
fn order_by_may_name_a_returned_column_or_the_aggregate_itself() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) return t.state, count(t) order by count(t) desc, t.state"), json!([{"t.state": "open", "count(t)": 2}, {"t.state": "done", "count(t)": 1}]));
    assert_eq!(read(&mut c, "match (t:Task) return t.name as name order by name desc limit 2"), json!(["write", "test"]));
}

#[test]
fn contains_starts_with_and_ends_with_test_text_inside_a_match() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) where t.name contains 'it' return t.name"), json!(["write"]));
    assert_eq!(read(&mut c, "match (t:Task) where t.name STARTS WITH 'sh' return t.name"), json!(["ship"]));
    assert_eq!(read(&mut c, "match (t:Task) where t.name ends with 'est' or t.name contains 'ship' return t.name"), json!(["test", "ship"]));
    assert_eq!(read(&mut c, "match (t:Task) where not t.name contains 'e' return t.name"), json!(["ship"]));
}

#[test]
fn true_false_and_null_are_written_as_cypher_writes_them_inside_a_match() {
    let mut c = world();
    assert_eq!(read(&mut c, "match (t:Task) where t.state == 'open' and t.missing == null return count(t)"), json!([2]));
    assert_eq!(read(&mut c, "match (t:Task) where (t.n > 1) == true return t.name"), json!(["write", "test"]));
    assert_eq!(read(&mut c, "match (t:Task) where (t.n > 1) == FALSE return t.name"), json!(["ship"]));
}

#[test]
fn the_errors_name_what_is_wrong() {
    let mut c = world();
    let mut e = |s: &str| read(&mut c, s)["error"].as_str().unwrap_or("").to_string();
    assert!(e("optional match (a:Task) return a").contains("optional match"), "optional match is named as a clause that is not built");
    assert!(e("match (a:Task) where a.name =~ 'x.*' return a").contains("=~"), "a regex test is named as not built");
    let m = e("match (a:Task) wherever a.n > 1 return a");
    assert!(m.contains("wherever"), "the token that is in the way is named: {m}");
    let r = e("match (a:Task) return a.name + '!'");
    assert!(r.contains("as <name>") || r.contains("as name"), "an expression column says how to name it: {r}");
}

#[test]
fn order_by_and_sort_by_tolerate_nulls_and_mixed_types_as_a_total_order() {
    let mut c = Core::new();
    // Enough mixed rows to trigger Rust's smallsort/driftsort total-order check (reproduces Memo's Chat query crash):
    // some Chat entities have `name` strings, others have `name: None` (missing), plus numbers, booleans and entities.
    for i in 0..40 {
        let mut props = json!({"text": format!("msg {i}")}).as_object().unwrap().clone();
        if i % 4 == 0 { props.insert("name".into(), json!(format!("room-{i:02}"))); }
        c.load(format!("Chat:m{i:02}"), "Chat".into(), props, None, 0.0);
    }
    let res = read(&mut c, "match (a:Chat) where a.text != null return a.name, a.text order by a.name desc limit 6");
    let rows = res.as_array().expect("order by with nulls must not panic");
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0]["a.name"], json!("room-36"));
    assert_eq!(rows[1]["a.name"], json!("room-32"));
    assert_eq!(rows[2]["a.name"], json!("room-28"));
    assert_eq!(rows[3]["a.name"], json!("room-24"));
    assert_eq!(rows[4]["a.name"], json!("room-20"));
    assert_eq!(rows[5]["a.name"], json!("room-16"));

    // Mixed types in both `order by` and `sort_by`: ints, floats, strings, nulls, bools, entities
    for (i, v) in [json!(null), json!("b"), json!(10), json!("a"), json!(2.5), json!(true), json!(1), json!(null), json!("c"), json!(0)].into_iter().enumerate() {
        let mut props = json!({"k": i}).as_object().unwrap().clone();
        if !v.is_null() { props.insert("v".into(), v); }
        c.load(format!("Mix:{i}"), "Mix".into(), props, None, 0.0);
    }
    let asc = read(&mut c, "match (m:Mix) return m.v order by m.v");
    let desc = read(&mut c, "match (m:Mix) return m.v order by m.v desc");
    assert_eq!(asc.as_array().unwrap().len(), 10);
    assert_eq!(desc.as_array().unwrap().len(), 10);
    // Nulls first ascending, last descending
    assert!(asc[0].is_null() && asc[1].is_null());
    assert!(desc[8].is_null() && desc[9].is_null());

    // sort_by builtin on mixed types
    let sb_asc = read(&mut c, "sort_by([{'v': None}, {'v': 'b'}, {'v': 10}, {'v': 'a'}, {'v': 2}, {'v': True}, {'v': None}, {'v': 'c'}, {'v': 0}], 'v', False)");
    let sb_desc = read(&mut c, "sort_by([{'v': None}, {'v': 'b'}, {'v': 10}, {'v': 'a'}, {'v': 2}, {'v': True}, {'v': None}, {'v': 'c'}, {'v': 0}], 'v', True)");
    assert_eq!(sb_asc.as_array().unwrap().len(), 9);
    assert_eq!(sb_desc.as_array().unwrap().len(), 9);
    assert!(sb_asc[0]["v"].is_null() && sb_asc[1]["v"].is_null());
    assert!(sb_desc[7]["v"].is_null() && sb_desc[8]["v"].is_null());
}
