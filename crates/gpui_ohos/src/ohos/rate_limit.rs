//! 一个时间窗口内最多放行一次：日志限频共用这一份实现。

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 一个时间窗口内最多放行一次。
pub struct RateLimit {
    window: Duration,
    last: Mutex<Option<Instant>>,
}

impl RateLimit {
    pub const fn new(window: Duration) -> RateLimit {
        RateLimit {
            window,
            last: Mutex::new(None),
        }
    }

    pub fn allow(&self) -> bool {
        let now = Instant::now();
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match *last {
            Some(previous) if now.duration_since(previous) < self.window => false,
            _ => {
                *last = Some(now);
                true
            }
        }
    }
}