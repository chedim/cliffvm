//! `dict(pairs)` (#1143): a dict made of [key, value] pairs, for keys that are computed.
use serde_json::{json, Value as J};

fn eval(src: &str) -> J { serde_json::from_str(&cliffvm::evaluate_json(src, "{}").unwrap_or_else(|e| format!("{{\"error\": {}}}", json!(e)))).unwrap() }

#[test]
fn pairs_become_a_dict_and_a_later_key_wins() {
    let out = eval("dict([[x, len(x)] for x in ['a', 'bb', 'a']])").to_string();
    assert!(out.contains("\"a\":1") && out.contains("\"bb\":2"), "{out}");
}

#[test]
fn anything_that_is_not_a_list_of_text_keyed_pairs_is_an_error() {
    for bad in ["dict(1)", "dict([1])", "dict([[1, 2]])", "dict([['a']])"] { assert!(eval(bad).to_string().contains("dict("), "{bad}: {}", eval(bad)); }
    assert!(eval("dict([])").to_string().contains("{}"));
}

#[test]
fn split_is_the_pair_of_join() {
    assert!(eval("split('/a/b.txt', '/')").to_string().contains("[\"\",\"a\",\"b.txt\"]"), "{}", eval("split('/a/b.txt', '/')"));
    assert!(eval("join(split('a,b', ','), ',')").to_string().contains("\"a,b\""));
    assert!(eval("split('abc', '')").to_string().contains("split("));
}
