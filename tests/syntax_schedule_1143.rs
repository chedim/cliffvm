//! The schedule line in the text form (#1143): where it is kept on a definition, that `print` writes it back, and what the reader refuses.
use cliffvm::syntax::{parse, parse_pack, print, Sched};

#[test]
fn a_setter_keeps_its_line_and_print_writes_it_back() {
    let (sets, _) = parse_pack("Note.go on-setter s1:\n  ALWAYS:\n    this.a = 1\n  offset 4s after time(ref(Boot:main.started))\nNote.go on-setter s2:\n  WHEN this.a:\n    this.b = 1\n  ELSE:\n    this.b = 2\n  every 2h\n").unwrap();
    assert_eq!(sets[0].sched, Some(Sched::After { secs: 4.0, anchor: "time(ref(Boot:main.started))".into() }));
    assert_eq!(sets[1].sched, Some(Sched::Every { secs: 7200.0 }));
    assert_eq!(parse(&print(&sets)).unwrap(), sets, "print is the inverse of the reader, line included");
}

#[test]
fn a_getter_keeps_its_line_whatever_its_form() {
    let (_, gets) = parse_pack("Note.a getter: 1\n  offset 4s after this.t\nNote.b getter:\n  q = 2\n  q + 1\n  every 1d\nNote.c getter:\n  WHEN this.q: 1\n  ELSE: 2\n  offset 0s after 5\nNote.d getter: 7\n").unwrap();
    let by = |p: &str| gets.iter().find(|g| g.prop == p).unwrap();
    assert_eq!(by("a").sched, Some(Sched::After { secs: 4.0, anchor: "this.t".into() }));
    assert_eq!(by("a").expr, "1", "the line is not part of the expression");
    assert_eq!(by("b").sched, Some(Sched::Every { secs: 86400.0 }));
    assert_eq!(by("c").sched, Some(Sched::After { secs: 0.0, anchor: "5".into() }));
    assert_eq!(by("d").sched, None);
}

#[test]
fn a_name_that_looks_like_the_keyword_is_still_a_local() {
    let (_, gets) = parse_pack("Note.a getter:\n  every = 3\n  offset = 4\n  every + offset\n").unwrap();
    assert_eq!(gets[0].sched, None);
}

#[test]
fn the_anchor_must_be_an_expression() {
    let e = parse_pack("Note.a getter:\n  1\n  offset 4s after (this.t +\n").unwrap_err();
    assert!(e.contains("anchor"), "{e}");
}

#[test]
fn a_cron_string_is_a_line_and_one_duration_token_is_a_grid() {
    let (sets, _) = parse_pack("Note.go on-setter s1:\n  ALWAYS:\n    this.a = 1\n  every 0 9 * * 1-5\nNote.go on-setter s2:\n  ALWAYS:\n    this.b = 1\n  every 30s\nNote.go on-setter s3:\n  ALWAYS:\n    this.c = 1\n  every @every 90s\n").unwrap();
    assert_eq!(sets[0].sched, Some(Sched::Cron { text: "0 9 * * 1-5".into() }));
    assert_eq!(sets[1].sched, Some(Sched::Every { secs: 30.0 }));
    assert_eq!(sets[2].sched, Some(Sched::Cron { text: "@every 90s".into() }));
    assert_eq!(parse(&print(&sets)).unwrap(), sets);
}

#[test]
fn a_documented_scheduled_setter_prints_back_with_its_comment_and_its_line() {
    // 0.8.4's printer writes a setter's doc as comment lines; the schedule line stays the last line of the definition (#1143)
    let src = "-- tidy the notes\n-- once a day\nNote.go on-setter s1:\n  ALWAYS:\n    this.a = 1\n  every 1d\n";
    let (sets, _) = parse_pack(src).unwrap();
    assert_eq!(sets[0].doc, "tidy the notes\nonce a day");
    assert_eq!(sets[0].sched, Some(Sched::Every { secs: 86400.0 }));
    let text = print(&sets);
    assert!(text.starts_with("-- tidy the notes\n-- once a day\nNote.go on-setter s1:"), "{}", text);
    assert!(text.trim_end().ends_with("every 86400s"), "{}", text);
    assert_eq!(parse(&text).unwrap(), sets, "print then parse is the same setters, doc and line included");
}
