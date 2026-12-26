//! A hang reports itself (#1143): with an owner's round budget a round that runs longer is named (the getter or setter that is open) on `GET /global/busy`, answered by the door's own thread while the engine is busy.
mod common;
use cliffvm::stats;
use cliffvm::store::Store;
use serde_json::{json, Value as J};
use std::io::{Read, Write as IoWrite};
use std::net::TcpStream;
use std::sync::Mutex;

static ONE: Mutex<()> = Mutex::new(());   // the round state is the process's

fn get(port: u64, path: &str) -> (String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    (head.lines().next().unwrap_or("").to_string(), body.to_string())
}

#[test]
fn a_round_past_the_budget_is_named_by_the_door_while_the_engine_is_busy() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    stats::set_on(true);
    stats::set_round_budget_s(0.05);
    let st = Store::io_only(std::env::temp_dir().to_str().unwrap());
    st.set_plain(true, None);
    let r = cliffvm::http::listen(&st, "Http:door", &json!({"port": 0, "id": 1}));
    let port = r["port"].as_u64().expect("listening");
    // the engine thread: one long round inside one getter
    let busy = std::thread::spawn(|| {
        let _round = stats::round();
        let _s = stats::scope(stats::KIND_GETTER, "Slow", "answer", "p", "Slow:a");
        std::thread::sleep(std::time::Duration::from_millis(600));
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (status, body) = get(port, "/global/busy");
    assert!(status.contains("200"), "the door answers while the engine is inside a round: {status}");
    let j: J = serde_json::from_str(&body).unwrap_or_else(|e| panic!("json: {e}: {body}"));
    assert_eq!(j["running"], json!(true));
    assert!(j["key"].as_str().unwrap_or("").contains("Slow.answer"), "it names the getter: {j}");
    assert!(j["round_s"].as_f64().unwrap() >= 0.05, "{j}");
    busy.join().unwrap();
    let (_, body) = get(port, "/global/busy");
    let j: J = serde_json::from_str(&body).unwrap();
    assert_eq!(j["running"], json!(false));
    assert!(j["last"]["key"].as_str().unwrap_or("").contains("Slow.answer"), "the longest round is remembered: {j}");
}
