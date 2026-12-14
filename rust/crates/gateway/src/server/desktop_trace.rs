//! 本实例的请求时间线只保留阶段、计量和请求标识，不保存正文、请求头或凭据。

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};

use super::{AppState, ModelDispatch};
use crate::ledger::{Ledger, UsageRecord};

#[derive(Default)]
pub(super) struct DesktopTrace {
    attempts: Cell<u32>,
    progress: Arc<Mutex<Progress>>,
}

#[derive(Default)]
struct Progress {
    events: Vec<Value>,
    finished: bool,
}

impl Progress {
    fn mark(&mut self, event: &'static str) {
        self.events.push(json!({
            "event": event,
            "at": chrono::Utc::now().timestamp_millis(),
        }));
    }

    // 结束与中断按请求互斥。正常写入先完成时，退出路径不能补写第二条。
    fn record(&mut self, ledger: &Ledger, record: UsageRecord<'_>, source: &str) {
        if self.finished {
            return;
        }
        if matches!(
            record.status,
            "upstream_transient_retried" | "degenerate_repetition_retried"
        ) {
            // 物理重试仍有消耗，但不结束当前逻辑请求。
            ledger.record_with_trace(record, source, &self.events);
            return;
        }
        if let Some(ms) = record.first_token_ms {
            let elapsed = record.started_at.elapsed().as_millis() as i64;
            let at = chrono::Utc::now()
                .timestamp_millis()
                .saturating_sub(elapsed.saturating_sub(ms as i64));
            self.events.push(json!({"event":"first_token","at":at}));
        }
        self.mark("finished");
        self.events.sort_by_key(|v| v["at"].as_i64());
        ledger.record_with_trace(record, source, &self.events);
        self.finished = true;
    }
}

impl DesktopTrace {
    pub(super) fn start() -> Self {
        let trace = Self::default();
        trace.mark("received");
        trace
    }

    fn mark(&self, event: &'static str) {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mark(event);
    }
}

/// 仅从通过校验的协议处理器登记元数据，复用普通结算的来源和模型。
pub(super) struct PendingUsage {
    progress: Arc<Mutex<Progress>>,
    started_at: Instant,
    source: &'static str,
    protocol: &'static str,
    model: String,
    stream: bool,
}

impl PendingUsage {
    fn interrupt(self, ledger: &Ledger, request_id: &str) {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(
                ledger,
                UsageRecord {
                    model: &self.model,
                    stream: self.stream,
                    started_at: self.started_at,
                    usage: None,
                    input_estimate: 0,
                    output_estimate: 0,
                    status: "cancelled",
                    protocol: Some(self.protocol),
                    key_id: None,
                    request_id: Some(request_id),
                    attribution: "absent",
                    first_token_ms: None,
                },
                self.source,
            );
    }
}

pub(super) fn interrupt_pending(state: &AppState) {
    let Some(drain) = &state.desktop_drain else {
        return;
    };
    let pending = {
        let mut drain = drain.lock().unwrap_or_else(|e| e.into_inner());
        drain.stopping = true;
        std::mem::take(&mut drain.pending_usage)
    };
    // 写盘时不占用准入锁，也不等待上游继续输出。
    for (id, request) in pending {
        request.interrupt(&state.ledger, &id);
    }
}

impl ModelDispatch<'_> {
    pub(crate) fn track_usage(
        &self,
        model: &str,
        stream: bool,
        protocol: &'static str,
        source: &'static str,
        started_at: Instant,
    ) {
        let (Some(trace), Some(drain)) = (&self.trace, &self.state.desktop_drain) else {
            return;
        };
        let usage = PendingUsage {
            progress: Arc::clone(&trace.progress),
            started_at,
            source,
            protocol,
            model: model.to_string(),
            stream,
        };
        let mut state = drain.lock().unwrap_or_else(|e| e.into_inner());
        if state.stopping {
            drop(state);
            usage.interrupt(&self.state.ledger, &self.request.request_id);
        } else {
            state
                .pending_usage
                .insert(self.request.request_id.clone(), usage);
        }
    }

    pub(crate) fn begin_attempt(&self) {
        if let Some(trace) = &self.trace {
            let previous = trace.attempts.get();
            if previous > 0 {
                trace.mark("retry");
            }
            trace.attempts.set(previous + 1);
        }
    }

    pub(crate) fn mark(&self, event: &'static str) {
        if let Some(trace) = &self.trace {
            trace.mark(event);
        }
    }

    pub(crate) fn record_usage(&self, record: UsageRecord<'_>) {
        self.record_sourced_usage(record, "daily");
    }

    pub(crate) fn record_sourced_usage(&self, record: UsageRecord<'_>, source: &str) {
        if let Some(trace) = &self.trace {
            trace
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record(&self.state.ledger, record, source);
        } else {
            self.state.ledger.record_from(record, source);
        }
    }
}

impl Drop for ModelDispatch<'_> {
    fn drop(&mut self) {
        if let (Some(_), Some(drain)) = (&self.trace, &self.state.desktop_drain) {
            let mut drain = drain.lock().unwrap_or_else(|e| e.into_inner());
            // 关停开始后由主线程统一结算。这里先移除会让它漏掉正在退出的线程。
            if !self
                .state
                .shutdown_request
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                drain.pending_usage.remove(&self.request.request_id);
            }
        }
    }
}
