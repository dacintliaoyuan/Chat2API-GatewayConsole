//! 桌面实例的请求限制。旧配置不额外限制并发，保留网关原有超时。
use super::{
    DEFAULT_FIRST_BYTE_TIMEOUT, DEFAULT_REQUEST_TOTAL_SECONDS, DEFAULT_SOCKET_SILENCE_TIMEOUT,
    MAX_REQUEST_TOTAL_SECONDS, MIN_REQUEST_TOTAL_SECONDS,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopLimits {
    pub concurrency: usize,
    pub queue: usize,
    pub first: u64,
    pub silence: u64,
    pub total: u64,
}

impl Default for DesktopLimits {
    fn default() -> Self {
        Self {
            concurrency: 0,
            queue: 64,
            first: DEFAULT_FIRST_BYTE_TIMEOUT.as_secs(),
            silence: DEFAULT_SOCKET_SILENCE_TIMEOUT.as_secs(),
            total: DEFAULT_REQUEST_TOTAL_SECONDS,
        }
    }
}

impl DesktopLimits {
    pub fn validate(&self) -> Result<(), String> {
        if self.concurrency > 128 {
            return Err("最大并发必须在 0–128 之间".into());
        }
        if self.queue > 1024 {
            return Err("排队上限必须在 0–1024 之间".into());
        }
        if !(MIN_REQUEST_TOTAL_SECONDS..=MAX_REQUEST_TOTAL_SECONDS).contains(&self.total) {
            return Err(format!(
                "请求总超时必须在 {MIN_REQUEST_TOTAL_SECONDS}–{MAX_REQUEST_TOTAL_SECONDS} 秒之间"
            ));
        }
        for (name, value) in [("首字超时", self.first), ("流式空闲超时", self.silence)] {
            if !(1..=MAX_REQUEST_TOTAL_SECONDS).contains(&value) {
                return Err(format!("{name}必须在 1–{MAX_REQUEST_TOTAL_SECONDS} 秒之间"));
            }
        }
        Ok(())
    }
}
