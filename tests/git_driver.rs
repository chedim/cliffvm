//! The native git read (src/drivers.rs `git_scan`): status/diff/log/branches/worktrees, argv only, no shell.
use cliffvm::drivers::git_scan;
use serde_json::json;
use std::path::{Path, PathBuf};

fn git(d: &Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(d).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn repo() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("git-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q"]);
    git(&d, &["config", "user.email", "t@example.invalid"]);
    git(&d, &["config", "user.name", "t"]);
    std::fs::write(d.join("a.txt"), "one\n").unwrap();
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "first commit"]);
    d
}

#[test]
fn status_log_branches_and_worktrees_are_read_without_a_shell() {
    let d = repo();
    let st = git_scan(&d, "status", &json!(null)).unwrap();
    assert!(st["entries"].as_array().unwrap().is_empty(), "a clean tree has no entries: {st}");
    assert!(!st["branch"].as_str().unwrap().is_empty());

    let log = git_scan(&d, "log", &json!(5)).unwrap();
    let log = log.as_array().unwrap();
    assert_eq!(log.len(), 1);
    assert!(log[0]["subject"].as_str().unwrap().contains("first commit"));
    assert!(!log[0]["hash"].as_str().unwrap().is_empty());

    let br = git_scan(&d, "branches", &json!(null)).unwrap();
    assert!(!br.as_array().unwrap().is_empty(), "at least the current branch");

    let wt = git_scan(&d, "worktrees", &json!(null)).unwrap();
    assert_eq!(wt.as_array().unwrap().len(), 1);
    assert_eq!(Path::new(wt.as_array().unwrap()[0]["path"].as_str().unwrap()).canonicalize().unwrap(), d.canonicalize().unwrap());

    let diff = git_scan(&d, "diff", &json!("HEAD")).unwrap();
    assert_eq!(diff.as_str().unwrap(), "", "a clean tree has an empty diff");
}

#[test]
fn a_dirty_tree_shows_its_entries_and_an_unknown_what_is_an_error() {
    let d = repo();
    std::fs::write(d.join("new.txt"), "x\n").unwrap();
    let st = git_scan(&d, "status", &json!(null)).unwrap();
    let e = st["entries"].as_array().unwrap();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["xy"], "??");
    assert_eq!(e[0]["path"], "new.txt");
    assert!(git_scan(&d, "cherry", &json!(null)).is_err());
    assert!(git_scan(&d.join("a.txt"), "status", &json!(null)).is_err(), "a file is not a repo root");
}
