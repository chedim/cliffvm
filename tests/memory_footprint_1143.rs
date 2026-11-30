//! The memory policy measures what the process HOLDS, not what its allocator has not yet handed back (#1143, Memo 2026-11-27: `ps` said 5.1 GB resident, `footprint` said 614 MB, the
//! other 4.4 GB was freed memory the OS could take back; the policy compared the resident size with its 2.9 GB line, so it evicted 200 entities every pass, for ever, and reloaded them on
//! the next request). On macOS the reading is the physical footprint (`ri_phys_footprint`, what Activity Monitor and `footprint` call memory).
#![cfg(target_os = "macos")]
use cliffvm::host::process_rss;

fn footprint() -> u64 {
    unsafe {
        let mut ri: libc::rusage_info_v2 = std::mem::zeroed();
        let rc = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, &mut ri as *mut _ as *mut libc::rusage_info_t);
        assert_eq!(rc, 0, "proc_pid_rusage");
        ri.ri_phys_footprint
    }
}

#[test]
fn the_reading_is_the_physical_footprint() {
    let (a, b) = (process_rss().expect("a reading"), footprint());
    let diff = if a > b { a - b } else { b - a };
    assert!(diff < 8 << 20, "process_rss {a} vs physical footprint {b}: they differ by {diff} bytes (more than a few MB means it is another measure)");
}

#[test]
fn the_reading_follows_what_is_held_and_not_what_the_allocator_keeps_after_a_free() {
    let base = process_rss().unwrap();
    // 1.6 million small blocks (the allocator's small zones, like the entities and values of a seat): 400 MB held
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(1_600_000);
    for i in 0..1_600_000u32 { let mut v = vec![0u8; 250]; v[0] = i as u8; blocks.push(std::hint::black_box(v)); }
    let held = process_rss().unwrap();
    assert!(held >= base + (300 << 20), "400 MB held: reading went from {base} to {held}");
    std::hint::black_box(&blocks);
    drop(blocks);
    let after = process_rss().unwrap();
    assert!(after + (150 << 20) < held, "400 MB freed: the reading went from {held} to {after} (it was {base} before): freed memory the allocator keeps is not memory the process holds");
}
