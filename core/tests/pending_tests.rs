//! ホストへ出した非同期要求の未完了数（終了時に自分の callback だけを上限付きで待つ）。
use depth_map_core::pending::Pending;
use std::time::{Duration, Instant};

#[test]
fn nothing_pending_returns_at_once() {
    static PENDING: Pending = Pending::new();
    let started = Instant::now();
    assert!(PENDING.wait_idle(Duration::from_secs(5)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn gives_up_after_the_timeout_while_a_request_is_still_pending() {
    static PENDING: Pending = Pending::new();
    let _guard = PENDING.start();
    let started = Instant::now();
    assert!(!PENDING.wait_idle(Duration::from_millis(100)));
    assert!(started.elapsed() >= Duration::from_millis(100));
}

#[test]
fn returns_when_the_last_guard_is_dropped_on_another_thread() {
    static PENDING: Pending = Pending::new();
    let first = PENDING.start();
    let second = PENDING.start();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(first);
        std::thread::sleep(Duration::from_millis(50));
        drop(second);
    });
    let started = Instant::now();
    assert!(PENDING.wait_idle(Duration::from_secs(5)));
    // 2件とも終わる前には戻らない。
    assert!(started.elapsed() >= Duration::from_millis(90));
    worker.join().unwrap();
}
