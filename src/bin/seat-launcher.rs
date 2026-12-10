//! seat-launcher: the seat's assembler, split out of the engine `cliffvm` (the common graph keeps only `run` and `token mint`).
//! It finds the dist folder, the data folder, the door secret and the claude CLI, presses the common graph's packs (`apps/graph.packs`)
//! then the seat's (`apps/seat.packs`) and the page (`apps/barest.c1f`) into one `run`, and layers the seat on the common graph.
//! Its options are in docs/cliffvm.md.
use std::sync::atomic::{AtomicBool, Ordering};

use cliffvm::cli;

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_term(_: libc::c_int) { STOP.store(true, Ordering::SeqCst); }

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") { println!("{}", cli::SERVE_USAGE); return; }
    let s = match cli::parse_serve(&args) {
        Ok(s) => s,
        Err(e) => { eprintln!("seat-launcher: {e}"); std::process::exit(64); }
    };
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from(std::env::args().next().unwrap_or_default()));
    let code = cli::serve(&s, &exe, &STOP);
    cliffvm::channel::close_all();   // the programs a channel kept open must not outlive the seat
    std::process::exit(code);
}
