//! ホストへ出して callback がまだ返っていない非同期要求の数。
//!
//! 終了時に自分の callback だけを時間上限付きで待つために使う。ホストの
//! `wait_rendering_task` は本体の終了処理中に呼ぶと戻らず、プロセスが残った（実機で確認）。
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Pending(AtomicUsize);

/// 要求1件分。callback と一緒に破棄されると未完了数が減る。
pub struct PendingGuard<'a>(&'a Pending);

impl Pending {
    pub const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    pub fn start(&self) -> PendingGuard<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        PendingGuard(self)
    }

    /// 未完了が無くなれば `true`。`timeout` を過ぎても残っていれば `false`。
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.0.load(Ordering::SeqCst) != 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        (self.0).0.fetch_sub(1, Ordering::SeqCst);
    }
}
