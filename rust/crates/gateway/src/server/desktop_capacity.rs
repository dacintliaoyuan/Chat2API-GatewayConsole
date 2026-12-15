//! Only the local desktop instance opts into this FIFO. A slot covers the
//! entire logical request, including retries and delivery of the last SSE byte.
use super::*;
use std::collections::VecDeque;
use std::sync::Condvar;

#[derive(Default)]
pub(super) struct Capacity {
    active: usize,
    next: u64,
    bytes: u64,
    waiting: VecDeque<u64>,
    wake: Arc<Condvar>,
}

impl Capacity {
    pub(super) fn queued(&self) -> usize {
        self.waiting.len()
    }
}

impl ModelDispatch<'_> {
    pub(crate) fn deadline(&self, started_at: Instant) -> Instant {
        if self.state.config.desktop_limits.is_some() {
            self.started + self.state.config.request_total
        } else {
            started_at + self.state.config.request_total
        }
    }

    pub(crate) fn first_deadline(&self, total: Instant) -> Instant {
        let base = if self.state.config.desktop_limits.is_some() {
            self.first_sent.get().unwrap_or_else(Instant::now)
        } else {
            Instant::now()
        };
        (base + self.state.config.first_byte_timeout).min(total)
    }

    pub(super) fn acquire_capacity(&self) -> Result<(), GatewayError> {
        let Some(limits) = self.state.config.desktop_limits else {
            return Ok(());
        };
        if limits.concurrency == 0 {
            return Ok(());
        }
        let drain = self
            .state
            .desktop_drain
            .as_ref()
            .expect("validated desktop instance");
        let mut guard = drain.lock().unwrap_or_else(|e| e.into_inner());
        let pool = &mut guard.capacity;
        if pool.active < limits.concurrency && pool.waiting.is_empty() {
            pool.active += 1;
            self.capacity_slot.set(true);
            return Ok(());
        }
        let bytes = match &self.request.body {
            BodyRead::Complete(b) => b.capacity() as u64,
            _ => 0,
        };
        if pool.waiting.len() >= limits.queue
            || pool.bytes.saturating_add(bytes) > crate::ingress::DEFAULT_RECOVERY_QUEUE_MAX_BYTES
        {
            return Err(
                GatewayError::new(503, "本实例的请求等待队列已满", "desktop_queue_full")
                    .with_retry_after("1"),
            );
        }
        self.mark("queued");
        let ticket = pool.next;
        pool.next = pool.next.wrapping_add(1);
        pool.waiting.push_back(ticket);
        pool.bytes += bytes;
        let wake = pool.wake.clone();
        let deadline = self.deadline(self.started);
        let result = loop {
            drop(guard);
            let closed = self.cancelled();
            guard = drain.lock().unwrap_or_else(|e| e.into_inner());
            let left = deadline.saturating_duration_since(Instant::now());
            if closed {
                break Err(GatewayError::new(
                    499,
                    "调用方已取消请求",
                    "client_disconnected",
                ));
            }
            if left.is_zero() {
                break Err(GatewayError::new(
                    504,
                    "等待并发名额超过请求总时限",
                    "desktop_queue_timeout",
                ));
            }
            if guard.capacity.waiting.front() == Some(&ticket)
                && guard.capacity.active < limits.concurrency
            {
                guard.capacity.active += 1;
                self.capacity_slot.set(true);
                break Ok(());
            }
            // A disconnected TCP peer cannot signal the condition variable.
            // Wake for a bounded cancellation check even if no slot is freed.
            guard = wake
                .wait_timeout(guard, left.min(Duration::from_millis(100)))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        guard.capacity.waiting.retain(|v| *v != ticket);
        guard.capacity.bytes -= bytes;
        wake.notify_all();
        result
    }

    pub(super) fn release_capacity(&self) {
        if self.capacity_slot.replace(false) {
            let mut g = self
                .state
                .desktop_drain
                .as_ref()
                .expect("desktop slot")
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            g.capacity.active -= 1;
            g.capacity.wake.notify_all();
        }
    }
}
