//! The native search getters (src/drivers.rs `scan`): `walk` lists files, `grep` lists matching lines. No shell, no external binary.
use cliffvm::drivers::scan;
use serde_json::Value as J;

fn dir() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("search-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("sub")).unwrap();
    std::fs::create_dir_all(d.join("target")).unwrap();
    std::fs::create_dir_all(d.join(".hidden")).unwrap();
    std::fs::write(d.join("a.txt"), "one\nneedle here\n").unwrap();
    std::fs::write(d.join("sub/b.txt"), "no match\n").unwrap();
    std::fs::write(d.join("target/c.txt"), "needle in build output\n").unwrap();
    std::fs::write(d.join(".hidden/d.txt"), "needle hidden\n").unwrap();
    std::fs::write(d.join("bin.dat"), b"needle\0binary").unwrap();
    d
}

#[test]
fn grep_finds_matching_lines_and_skips_build_hidden_and_binary() {
    let d = dir();
    let out = scan(&d, "grep", "needle", 200).unwrap();
    let r = &out;
    assert_eq!(r.len(), 1, "only a.txt matches: {r:?}");
    assert_eq!(r[0]["path"], "a.txt");
    assert_eq!(r[0]["line"], 2);
    assert_eq!(r[0]["text"], "needle here");
}

#[test]
fn walk_filters_by_relative_path() {
    let d = dir();
    let all = scan(&d, "walk", "", 200).unwrap();
    let paths: Vec<String> = all.iter().map(|r| r["path"].as_str().unwrap().to_string()).collect();
    assert!(paths.contains(&"a.txt".to_string()) && paths.contains(&"sub/b.txt".to_string()), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with("target/") || p.starts_with(".hidden/")), "{paths:?}");
    let sub = scan(&d, "walk", "sub/", 200).unwrap();
    assert_eq!(sub.len(), 1);
    assert_eq!(sub[0]["path"], "sub/b.txt");
}

#[test]
fn max_caps_the_rows_and_a_file_is_not_a_root() {
    let d = dir();
    let two = scan(&d, "walk", "", 2).unwrap();
    assert_eq!(two.len(), 2);
    let f = d.join("a.txt");
    assert!(scan(&f, "grep", "needle", 10).is_err(), "a file is not a search root");
    let _ = J::Null;
}
