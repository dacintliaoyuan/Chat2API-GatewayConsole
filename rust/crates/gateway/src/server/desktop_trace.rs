//! 只在本实例的逻辑请求上积累阶段和时间，不保存正文、请求头或凭据。

use std::cell::{Cell, RefCell};

use serde_json::{json, Value};

use super::ModelDispatch;
use crate::ledger::UsageRecord;

#[derive(Default)]
pub(super) struct DesktopTrace {
    attempts: Cell<u32>,
    events: RefCell<Vec<Value>>,
}

impl DesktopTrace {
    pub(super) fn start() -> Self {
        let trace = Self::default();
        trace.mark("received");
        trace
    }

    fn mark(&self, event: &'static str) {
        self.events.borrow_mut().push(json!({
            "event": event,
            "at": chrono::Utc::now().timestamp_millis(),
        }));
    }
}

impl ModelDispatch<'_> {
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
    pub(crate) fn record_sourced_usage(&self, record: UsageRecord<'_>, source:&str) {
        if let Some(trace) = &self.trace {
            if let Some(ms) = record.first_token_ms {
                let elapsed = record.started_at.elapsed().as_millis() as i64;
                let at = chrono::Utc::now()
                    .timestamp_millis()
                    .saturating_sub(elapsed.saturating_sub(ms as i64));
                trace
                    .events
                    .borrow_mut()
                    .push(json!({"event":"first_token","at":at}));
            }
            trace.mark("finished");
            trace.events.borrow_mut().sort_by_key(|v| v["at"].as_i64());
            self.state
                .ledger
                .record_with_trace(record, source, &trace.events.borrow());
        } else {
            self.state.ledger.record_from(record,source);
        }
    }
}
