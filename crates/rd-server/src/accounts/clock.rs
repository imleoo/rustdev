use std::time::{SystemTime, UNIX_EPOCH};

/// 时间来源，单位秒。测试里换成可手动拨动的时钟，避免等一小时去验证限流窗口。
pub trait Clock: Send + Sync {
    fn now(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}
