//! 模型页只保存测速读数。用量由网关和其他 Chat 请求共用一次记账。
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::ModelsPage;
use crate::gateway::ControlToken;
use crate::models::ProbeHistoryRow;
use crate::overview::Tone;

#[derive(Serialize, Deserialize)]
pub(super) struct Sample {
    pub model: String,
    #[serde(default)]
    standard: bool,
    #[serde(default)]
    report: Option<String>,
    time: String,
    pub(super) request_id: Option<String>,
    first_ms: Option<f64>,
    total_ms: f64,
    output: Option<u64>,
    pub(super) result: String,
}

impl Sample {
    fn measure(base: &str, token: &ControlToken, model: String, now: i64) -> Self {
        let mut sample = Self {
            model,
            standard: false,
            report: None,
            time: chrono::DateTime::from_timestamp_millis(now)
                .unwrap_or_default()
                .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            request_id: None,
            first_ms: None,
            total_ms: 0.,
            output: None,
            result: String::new(),
        };
        let agent = crate::local_http::agent(Duration::from_secs(90));
        let request = agent
            .post(&format!("{base}/v1/chat/completions"))
            .set("X-Admin-Control", token.expose())
            .set("X-Model-Test", "speed");
        let body = json!({
            "model":sample.model, "stream":true, "max_tokens":256,
            "stream_options":{"include_usage":true},
            "messages":[{"role":"user","content":"请依次写出从 1 到 100 的整数，用空格分隔，不要添加说明。"}]
        });
        let start = Instant::now();
        sample.result = match request.send_json(body) {
            Ok(response) | Err(ureq::Error::Status(_, response)) => sample.consume(response, start),
            Err(ureq::Error::Transport(error)) => transport_result(&error),
        };
        sample.total_ms = start.elapsed().as_secs_f64() * 1000.;
        sample
    }

    fn consume(&mut self, response: ureq::Response, start: Instant) -> String {
        self.request_id = response
            .header("X-Request-Id")
            .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned);
        match response.status() {
            200 => (),
            status @ 300..=399 => return crate::local_http::redirect_error(status),
            408 | 504 => return "超时".into(),
            code => return format!("失败 · HTTP {code}"),
        }
        let mut event = String::new();
        for line in BufReader::new(response.into_reader().take(4 * 1024 * 1024)).lines() {
            let line = match line {
                Ok(line) => line,
                Err(error) => {
                    return match crate::local_http::body_io_error(&error) {
                        crate::local_http::BodyReadError::Timeout => "超时",
                        crate::local_http::BodyReadError::Truncated => "失败 · 流读取截断",
                        crate::local_http::BodyReadError::Interrupted
                        | crate::local_http::BodyReadError::InvalidJson => "失败 · 流读取中断",
                    }
                    .into()
                }
            };
            if let Some(data) = line.strip_prefix("data:") {
                event.push_str(data.trim_start());
                event.push('\n');
            }
            if !line.is_empty() || event.is_empty() {
                continue;
            }
            if event.trim() == "[DONE]" {
                return if self.first_ms.is_some() && self.output.is_some_and(|n| n > 0) {
                    "成功"
                } else {
                    "样本不足"
                }
                .into();
            }
            let Ok(chunk) = serde_json::from_str::<Value>(&event) else {
                return "失败 · 流格式异常".into();
            };
            event.clear();
            if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
                let code = error["code"].as_str().unwrap_or_default();
                return if matches!(
                    code,
                    "upstream_timeout"
                        | "upstream_first_byte_timeout"
                        | "request_deadline_exceeded"
                        | "request_timeout"
                ) {
                    "超时"
                } else {
                    "失败 · 流错误"
                }
                .into();
            }
            let delta = &chunk["choices"][0]["delta"];
            if self.first_ms.is_none()
                && ["content", "reasoning_content", "reasoning"]
                    .iter()
                    .any(|k| delta[*k].as_str().is_some_and(|s| !s.is_empty()))
            {
                self.first_ms = Some(start.elapsed().as_secs_f64() * 1000.);
            }
            if let Some(output) = chunk["usage"]["completion_tokens"]
                .as_u64()
                .or_else(|| chunk["usage"]["output_tokens"].as_u64())
            {
                self.output = Some(output);
            }
        }
        "失败 · 流未完整结束".into()
    }

    pub fn first(&self) -> Option<u64> {
        self.first_ms.map(|v| v.round() as u64)
    }
    pub fn rate(&self) -> Option<u64> {
        rate(self.output, self.total_ms).map(|n| (n * 10.).round() as u64)
    }

    pub fn history(&self) -> ProbeHistoryRow {
        let metric = |value: Option<f64>| {
            value
                .map(|n| format!("{n:.1}"))
                .unwrap_or_else(|| "未知".into())
        };
        let generation = self.first_ms.and_then(|first| {
            rate(
                self.output.and_then(|n| n.checked_sub(1)),
                self.total_ms - first,
            )
        });
        ProbeHistoryRow {
            model:self.model.clone(), time:self.time.clone(),
            result:format!("{} · {}",if self.standard {"标准测速"}else{"快速测速"},self.result),
            summary:format!("{}首字 {} ms · 生成 {} Token/s · 整次 {} Token/s · 总耗时 {:.1} ms · 输出 {} Token · 请求 {}",
                self.report.as_deref().unwrap_or(""),metric(self.first_ms),metric(generation),metric(rate(self.output,self.total_ms)),self.total_ms,
                self.output.map(|n|n.to_string()).unwrap_or_else(||"未知".into()),
                self.request_id.as_deref().unwrap_or("未知")),
            tone:if self.result=="成功"{Tone::Good}else{Tone::Bad},
        }
    }

    fn summary(rows: &[Sample]) -> String {
        fn stats(mut values: Vec<f64>) -> String {
            if values.len() != 3 {
                return "样本不足".into();
            }
            values.sort_by(f64::total_cmp);
            format!(
                "中位数 {:.1}（范围 {:.1}–{:.1}）",
                values[1], values[0], values[2]
            )
        }
        let successful: Vec<_> = rows.iter().filter(|s| s.result == "成功").collect();
        format!(
            "三次成功 {}/3 · 首字 ms {} · 整次 Token/s {} · 生成 Token/s {} · ",
            successful.len(),
            stats(successful.iter().filter_map(|s| s.first_ms).collect()),
            stats(
                successful
                    .iter()
                    .filter_map(|s| rate(s.output, s.total_ms))
                    .collect()
            ),
            stats(
                successful
                    .iter()
                    .filter_map(|s| rate(
                        s.output.and_then(|n| n.checked_sub(1)),
                        s.total_ms - s.first_ms?
                    ))
                    .collect()
            )
        )
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let _retention =
            um_gateway::retention_lock::RetentionLock::acquire(path).map_err(io::Error::other)?;
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let mut data = serde_json::to_vec(self)?;
        data.push(b'\n');
        file.write_all(&data)
    }
}

fn rate(output: Option<u64>, ms: f64) -> Option<f64> {
    let tokens = output?;
    (ms > 0. && tokens > 0).then(|| tokens as f64 * 1000. / ms)
}

fn transport_result(error: &ureq::Transport) -> String {
    match crate::local_http::transport_error(error) {
        crate::local_http::TransportError::UnconfirmedInstance => {
            crate::local_http::UnconfirmedInstance.to_string()
        }
        crate::local_http::TransportError::Timeout => "超时".into(),
        crate::local_http::TransportError::Refused => "失败 · 连接被拒绝".into(),
        crate::local_http::TransportError::Interrupted => "失败 · 连接中断".into(),
        crate::local_http::TransportError::Other => "失败 · 连接异常".into(),
    }
}

#[derive(Default)]
pub(super) struct Speed {
    pub samples: Vec<Sample>,
    pub running: bool,
    pub standard: bool,
    pub stopping: bool,
    pub progress: String,
    pub status: String,
    pub error: Option<String>,
}

impl Speed {
    pub fn load(path: &Path) -> Self {
        let mut speed = Self::default();
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return speed,
            Err(e) => {
                speed.error = Some(format!("测速历史读取失败：{e}"));
                return speed;
            }
        };
        for line in BufReader::new(file).lines() {
            match line.and_then(|line| Ok(serde_json::from_str(&line)?)) {
                Ok(sample) => speed.samples.push(sample),
                Err(e) => speed.error = Some(format!("部分测速历史不可读：{e}")),
            }
        }
        speed
    }
}

impl ModelsPage {
    pub(super) fn start_speed(&mut self, cx: &mut Context<Self>) {
        if self.speed.running
            || self.probe.as_ref().is_some_and(|p| p.running)
            || self.selection.is_empty()
        {
            return;
        }
        if !self.services.gateway_running() {
            self.speed.status = "本机网关未运行，无法测速".into();
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => Arc::new(token),
            Err(reason) => {
                self.speed.status = reason;
                cx.notify();
                return;
            }
        };
        let models = self.selection.clone();
        let repeats = if self.speed.standard { 3 } else { 1 };
        let total = models.len() * repeats;
        let base = self.services.base_url();
        let path = self.services.paths.instance_dir.join("model-speed.jsonl");
        let now = self.now;
        self.speed.running = true;
        self.speed.stopping = false;
        self.speed.status = "正在测速".into();
        self.speed.progress = format!("已完成 0/{total}");
        self.sync_table(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            for (index, model) in models.into_iter().enumerate() {
                for run in 0..repeats {
                    let (base, token, model) = (base.clone(), token.clone(), model.clone());
                    let mut sample = cx
                        .background_spawn(
                            async move { Sample::measure(&base, &token, model, now()) },
                        )
                        .await;
                    sample.standard = repeats == 3;
                    let count = index * repeats + run + 1;
                    let Ok(keep) = this.update(cx, |page, cx| {
                        let speed = &mut page.speed;
                        speed.progress = format!("已完成 {count}/{total}");
                        if speed.stopping {
                            sample.result = "取消".into();
                        }
                        speed.samples.push(sample);
                        if run == 2 {
                            let n = speed.samples.len();
                            let report = Sample::summary(&speed.samples[n - 3..]);
                            speed.samples[n - 1].report = Some(report);
                        }
                        let sample = speed.samples.last().unwrap();
                        if let Err(error) = sample.save(&path) {
                            speed.error = Some(format!("测速历史保存失败：{error}"));
                        }
                        let row = sample.history();
                        speed.status = format!("{} · {} · {}", row.model, row.result, row.summary);
                        speed.running = count < total && !speed.stopping;
                        let keep = speed.running;
                        if !keep && !speed.stopping && total > repeats {
                            page.batch_finished(cx);
                        }
                        page.sync_table(cx);
                        cx.notify();
                        keep
                    }) else {
                        return;
                    };
                    if !keep {
                        return;
                    }
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transport_error(
        kind: io::ErrorKind,
        inner: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> ureq::Transport {
        match ureq::Error::from(io::Error::new(kind, inner)) {
            ureq::Error::Transport(error) => error,
            other => panic!("expected transport error, got {other:?}"),
        }
    }

    #[test]
    fn unconfirmed_instance_marker_is_not_reported_as_timeout_or_connection_failure() {
        let error = transport_error(
            io::ErrorKind::PermissionDenied,
            crate::local_http::UnconfirmedInstance,
        );
        let result = transport_result(&error);
        assert_eq!(result, crate::local_http::UnconfirmedInstance.to_string());
        for leaked in ["超时", "失败", "连接", "PermissionDenied", "Network Error"] {
            assert!(!result.contains(leaked), "{leaked} leaked in {result}");
        }
    }

    #[test]
    fn transport_errors_keep_timeout_refusal_interruption_and_ordinary_labels() {
        let timeout = transport_error(io::ErrorKind::TimedOut, "fixture-timeout-secret");
        assert_eq!(transport_result(&timeout), "超时");
        let would_block = transport_error(io::ErrorKind::WouldBlock, "fixture-would-block-secret");
        assert_eq!(transport_result(&would_block), "超时");
        let permission =
            transport_error(io::ErrorKind::PermissionDenied, "fixture-permission-secret");
        assert_eq!(transport_result(&permission), "失败 · 连接异常");
        let refused = transport_error(io::ErrorKind::ConnectionRefused, "fixture-refused-secret");
        assert_eq!(transport_result(&refused), "失败 · 连接被拒绝");
        for kind in [
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::BrokenPipe,
        ] {
            let error = transport_error(kind, "fixture-interrupted-secret");
            assert_eq!(transport_result(&error), "失败 · 连接中断", "{kind:?}");
        }
    }

    #[test]
    fn redirect_statuses_are_rejected_instead_of_success_or_ordinary_http_failure() {
        for status in [300, 301, 302, 303, 304, 307, 308, 399] {
            let mut sample = Sample {
                model: "fixture-model".into(),
                standard: false,
                report: None,
                time: "2026-01-01 00:00:00".into(),
                request_id: None,
                first_ms: None,
                total_ms: 0.,
                output: None,
                result: String::new(),
            };
            let response = ureq::Response::new(status, "Redirect", "").unwrap();
            let result = sample.consume(response, Instant::now());
            assert_eq!(result, format!("已拒绝重定向（HTTP {status}）"));
            assert!(!result.contains("失败 · HTTP"), "{result}");
            assert_ne!(result, "成功");
        }
    }

    #[test]
    fn stream_error_codes_use_exact_timeout_allowlist() {
        let sample = || Sample {
            model: "fixture-model".into(),
            standard: false,
            report: None,
            time: "2026-01-01 00:00:00".into(),
            request_id: None,
            first_ms: None,
            total_ms: 0.,
            output: None,
            result: String::new(),
        };
        for code in [
            "upstream_timeout",
            "upstream_first_byte_timeout",
            "request_deadline_exceeded",
            "request_timeout",
        ] {
            let mut sample = sample();
            let body = format!("data: {{\"error\":{{\"code\":\"{code}\"}}}}\n\n");
            let response = ureq::Response::new(200, "OK", body.as_str()).unwrap();
            assert_eq!(sample.consume(response, Instant::now()), "超时", "{code}");
        }
        for code in [
            "upstream_stream_error",
            "timeout",
            "custom_timeout",
            "request_deadline_exceeded_extra",
        ] {
            let mut sample = sample();
            let body = format!("data: {{\"error\":{{\"code\":\"{code}\"}}}}\n\n");
            let response = ureq::Response::new(200, "OK", body.as_str()).unwrap();
            assert_eq!(
                sample.consume(response, Instant::now()),
                "失败 · 流错误",
                "{code}"
            );
        }
    }
}
