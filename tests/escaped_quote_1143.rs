//! A BACKSLASH ESCAPES THE QUOTE IN A STRING, FOR THE COMMENT AND THE SPLITTERS TOO (#1143, Memo 2026-11-29: a worker's mirror write `input = json('{"ask":"it\'s","run":"git log --oneline"}')` was refused with
//! "unterminated string": `strip_comment` read the `\'` as the end of the string, took the `--` after it for a comment and cut the line in the middle of the text). The lexer already honours `\\`, `\'`, `\"`.
mod common;

use cliffvm::host::{Host, Options};
use serde_json::{json, Map, Value as J};

fn props(v: J) -> Map<String, J> { v.as_object().unwrap().clone() }
fn host(pack: &str) -> Host {
    let n = common::unique();
    let mut o = Options::new(Some(std::env::temp_dir().join(format!("escq-{}-{n}.sqlite3", std::process::id())).to_string_lossy().to_string()));
    o.effects = false;
    let h = Host::open(o).unwrap();
    h.load_pack("q", pack).unwrap();
    h.rebuild();
    h
}

#[test]
fn a_comment_marker_after_an_escaped_quote_inside_a_string_is_part_of_the_string() {
    let h = host("PACK q 1\nPROP Thing.note: text\nPROP Thing.out: object\nThing.val getter: 'it\\'s -- not a comment'\nThing.dq getter: \"say \\\"hi\\\" -- still text\"   -- but this IS a comment\n");
    h.born("Thing:a", "Thing", props(json!({})), "person");
    assert_eq!(h.get("Thing:a", "val"), json!("it's -- not a comment"));
    assert_eq!(h.get("Thing:a", "dq"), json!("say \"hi\" -- still text"));
}

#[test]
fn an_escaped_backslash_before_the_closing_quote_does_close_the_string() {
    // `'a\\'` is the text `a\`; the `--` after the closing quote IS a comment
    let h = host("PACK q 1\nPROP Thing.note: text\nPROP Thing.out: object\nThing.val getter: 'a\\\\'   -- the rest is a comment 'with a quote\n");
    h.born("Thing:a", "Thing", props(json!({})), "person");
    assert_eq!(h.get("Thing:a", "val"), json!("a\\"));
}

#[test]
fn a_top_level_split_does_not_stop_at_an_escaped_quote() {
    // the `=` of a setter statement is found outside quotes: the text holds an escaped quote and an `=` after it
    let h = host("PACK q 1\nPROP Thing.note: text\nPROP Thing.out: object\nThing.go on-setter put:\n  WHEN this.go == True:\n    this.note = 'it\\'s a = b'\n");
    h.born("Thing:a", "Thing", props(json!({})), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Thing:a", "note"), json!("it's a = b"));
}

#[test]
fn a_write_target_with_an_escaped_quote_and_a_dot_in_its_text_finds_its_property() {
    // `last_top_dot`: the property is the last dot OUTSIDE quotes; the text before it holds `\'` and a `.`
    let h = host("PACK q 1\nPROP Thing.out: object\nPROP Thing.note: text\nThing.go on-setter put2:\n  WHEN this.go == True:\n    ('Thing:it\\'s.x').note = 'v'\n");
    h.born("Thing:a", "Thing", props(json!({})), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Thing:it's.x", "note"), json!("v"));
}

#[test]
fn a_one_argument_call_whose_text_holds_an_escaped_quote_and_a_bracket_is_read_whole() {
    // `one_arg_call` (`json(<text>)`): the `)` inside the text after a `\'` is text, not the end of the call
    let h = host("PACK q 1\nPROP Thing.note: text\nPROP Thing.out: object\nThing.go on-setter put3:\n  WHEN this.go == True:\n    this.out = json('{\"a\":\"it\\'s )\"}')\n");
    h.born("Thing:a", "Thing", props(json!({})), "person");
    h.write("Thing:a", "go", json!(true), "person");
    h.pump();
    assert_eq!(h.get("Thing:a", "out"), json!({"a": "it's )"}));
}
