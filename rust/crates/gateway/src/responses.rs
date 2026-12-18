//! OpenAI Responses surface (`POST /v1/responses`).
//!
//! Ports `chat2api.Handler._responses` and the pure translations in
//! `shared/responses_protocol.py`: request admission, the Responses-to-chat
//! translation, the chat/Messages response translations and the stream event
//! translation. The image-bearing tool-result branch uses the Anthropic Messages
//! upstream exactly like Python.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::body::{read_json_body, BodyPolicy};
use crate::chat::{
    explicit_error_reason, line_text, ChatResult, PRELUDE_MAX_BYTES, UPSTREAM_EOF_WITHOUT_DONE,
    UPSTREAM_FIRST_BYTE_TIMEOUT, UPSTREAM_PRELUDE_OVERFLOW, UPSTREAM_READ_ERROR,
    UPSTREAM_STREAM_ERROR,
};
use crate::error::{ErrorProtocol, GatewayError};
use crate::event_log::{
    AttemptStats, FinalFailure, ModelStreamEnd, ModelStreamProtocol, StreamOutputTiming,
    StreamTerminalMarkers,
};
use crate::gate::Admission;
use crate::http::{
    peer_disconnected_nonblocking_preserving_timeout, write_chunk, write_response_head, Request,
    Response,
};
use crate::ledger::{message_tokens, UsageRecord};
use crate::nonstream::{AggregateFailure, ChatCompletionAggregator};
use crate::reauth::{self, AuthWaitBudget, StatusAction};
use crate::retry::{self, LastAttempt, RetryLimits, RetryOutcome, RetryState};
use crate::server::AppState;
use crate::upstream::{post_compat, PostError, NextItem, StreamReader};

/// The frozen Responses request field whitelist.
pub const RESPONSES_FIELDS: [&str; 17] = [
    "model",
    "input",
    "instructions",
    "stream",
    "max_output_tokens",
    "temperature",
    "top_p",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "store",
    "prompt_cache_key",
    "prompt_cache_retention",
    "prompt_cache_options",
    "service_tier",
    "reasoning",
    "include",
];

const UPSTREAM_EOF_WITHOUT_MESSAGE_STOP: &str =
    "Upstream closed the stream before message_stop; the completion is incomplete.";

/// Python `valid_responses_request`: shape-only admission of the frozen subset.
pub fn valid_responses_request(body: &Map<String, Value>) -> bool {
    if body
        .keys()
        .any(|key| !RESPONSES_FIELDS.contains(&key.as_str()))
    {
        return false;
    }
    if !body
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        return false;
    }
    let source = body.get("input");
    match source {
        Some(Value::String(value)) if !value.is_empty() => {}
        Some(Value::Array(items)) if !items.is_empty() => {}
        _ => return false,
    }
    if !matches!(body.get("stream"), None | Some(Value::Bool(_))) {
        return false;
    }
    if body
        .get("store")
        .is_some_and(|value| value != &Value::Bool(false))
    {
        return false;
    }
    if body
        .get("max_output_tokens")
        .is_some_and(|value| !positive_integer(value))
    {
        return false;
    }
    for name in ["temperature", "top_p"] {
        if body
            .get(name)
            .is_some_and(|value| !value.is_number() || value.is_boolean())
        {
            return false;
        }
    }
    if body
        .get("instructions")
        .is_some_and(|value| !matches!(value, Value::Null | Value::String(_)))
    {
        return false;
    }
    if body
        .get("parallel_tool_calls")
        .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(_)))
    {
        return false;
    }
    if let Some(tools) = body.get("tools") {
        let Some(tools) = tools.as_array() else {
            return false;
        };
        for tool in tools {
            let Some(tool) = tool.as_object() else {
                return false;
            };
            let Some(kind) = tool.get("type").and_then(Value::as_str) else {
                return false;
            };
            if kind.is_empty() {
                return false;
            }
            if kind == "function"
                && !tool
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !name.is_empty())
            {
                return false;
            }
        }
    }
    if body
        .get("reasoning")
        .is_some_and(|value| !matches!(value, Value::Null | Value::Object(_)))
    {
        return false;
    }
    if body.get("include").is_some_and(|value| {
        !matches!(value, Value::Null | Value::Array(_))
            || value
                .as_array()
                .is_some_and(|items| items.iter().any(|item| !item.is_string()))
    }) {
        return false;
    }
    !responses_to_chat_messages(body).is_empty()
}

fn positive_integer(value: &Value) -> bool {
    value.as_u64().is_some_and(|number| number >= 1)
}

/// Python `_responses_text`: flatten Responses text parts into one string.
fn responses_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let mut texts = Vec::new();
            for part in parts {
                match part {
                    Value::String(text) => texts.push(text.clone()),
                    Value::Object(part) => {
                        if matches!(
                            part.get("type").and_then(Value::as_str),
                            Some("input_text" | "output_text" | "text")
                        ) {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                texts.push(text.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
            texts.join("\n")
        }
        _ => String::new(),
    }
}

/// Python `_responses_chat_content`: Responses content -> chat content.
fn responses_chat_content(content: Option<&Value>) -> Value {
    let Some(content) = content else {
        return Value::String(String::new());
    };
    if let Value::String(text) = content {
        return Value::String(text.clone());
    }
    let Value::Array(parts) = content else {
        return Value::String(String::new());
    };
    let mut translated = Vec::new();
    for part in parts {
        match part {
            Value::String(text) => translated.push(json!({"type": "text", "text": text})),
            Value::Object(part) => match part.get("type").and_then(Value::as_str) {
                Some("input_text" | "output_text" | "text") => {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        translated.push(json!({"type": "text", "text": text}));
                    }
                }
                Some("input_image") => {
                    let image_url = part.get("image_url");
                    let url = match image_url {
                        Some(Value::String(url)) => Some(url.clone()),
                        Some(Value::Object(image)) => {
                            image.get("url").and_then(Value::as_str).map(str::to_string)
                        }
                        _ => None,
                    };
                    if let Some(url) = url {
                        translated.push(json!({
                            "type": "image_url",
                            "image_url": {"url": url},
                        }));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    if !translated.is_empty()
        && translated
            .iter()
            .all(|part| part.get("type").and_then(Value::as_str) == Some("text"))
    {
        return Value::String(
            translated
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Value::Array(translated)
}

/// Python `responses_to_chat_messages`.
pub fn responses_to_chat_messages(data: &Map<String, Value>) -> Vec<Value> {
    let mut messages = Vec::new();
    if let Some(instructions) = data.get("instructions").and_then(Value::as_str) {
        if !instructions.is_empty() {
            messages.push(json!({"role": "system", "content": instructions}));
        }
    }
    let source = data.get("input");
    if let Some(Value::String(text)) = source {
        messages.push(json!({"role": "user", "content": text}));
        return messages;
    }
    let Some(Value::Array(items)) = source else {
        return messages;
    };
    for item in items {
        match item {
            Value::String(text) => messages.push(json!({"role": "user", "content": text})),
            Value::Object(item) => {
                let kind = item.get("type").and_then(Value::as_str);
                if kind == Some("message") || (kind.is_none() && item.contains_key("role")) {
                    let mut role = item.get("role").and_then(Value::as_str);
                    if matches!(role, Some("system" | "developer")) {
                        role = Some("system");
                    }
                    let Some(role) =
                        role.filter(|role| matches!(*role, "user" | "assistant" | "system"))
                    else {
                        continue;
                    };
                    messages.push(json!({
                        "role": role,
                        "content": responses_chat_content(item.get("content")),
                    }));
                } else if kind == Some("function_call") {
                    let (Some(call_id), Some(name)) = (
                        item.get("call_id").and_then(Value::as_str),
                        item.get("name").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    let arguments = arguments_or_empty(item.get("arguments"));
                    let call = json!({
                        "id": call_id,
                        "type": "function",
                        "function": {"name": name, "arguments": arguments},
                    });
                    let mut appended = false;
                    if let Some(Value::Object(last)) = messages.last_mut() {
                        if last.get("role").and_then(Value::as_str) == Some("assistant") {
                            if let Some(Value::Array(existing)) = last.get_mut("tool_calls") {
                                existing.push(call.clone());
                                appended = true;
                            } else if last.get("content").map_or(true, Value::is_null) {
                                last.insert("tool_calls".to_string(), json!([call]));
                                appended = true;
                            }
                        }
                    }
                    if !appended {
                        messages.push(json!({
                            "role": "assistant",
                            "content": Value::Null,
                            "tool_calls": [call],
                        }));
                    }
                } else if kind == Some("function_call_output") {
                    let Some(call_id) = item.get("call_id").and_then(Value::as_str) else {
                        continue;
                    };
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": responses_text(item.get("output")),
                    }));
                }
            }
            _ => {}
        }
    }
    messages
}

/// Python `responses_to_chat_tools`.
fn responses_to_chat_tools(tools: Option<&Value>) -> Vec<Value> {
    let mut translated = Vec::new();
    let Some(Value::Array(tools)) = tools else {
        return translated;
    };
    for tool in tools {
        let Some(tool) = tool.as_object() else {
            continue;
        };
        if tool.get("type").and_then(Value::as_str) != Some("function") {
            continue;
        }
        let Some(name) = tool
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let mut function = Map::new();
        function.insert("name".to_string(), json!(name));
        if let Some(description) = tool.get("description").and_then(Value::as_str) {
            function.insert("description".to_string(), json!(description));
        }
        if let Some(parameters) = tool.get("parameters").and_then(Value::as_object) {
            function.insert("parameters".to_string(), Value::Object(parameters.clone()));
        }
        if let Some(strict) = tool.get("strict").and_then(Value::as_bool) {
            function.insert("strict".to_string(), json!(strict));
        }
        translated.push(json!({"type": "function", "function": function}));
    }
    translated
}

/// Python `responses_to_chat_tool_choice`.
fn responses_to_chat_tool_choice(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::String(value)) => Some(Value::String(value.clone())),
        Some(Value::Object(value)) => match value.get("type").and_then(Value::as_str) {
            Some(kind @ ("auto" | "none" | "required")) => Some(json!(kind)),
            Some("function") => value
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(|name| json!({"type": "function", "function": {"name": name}})),
            _ => None,
        },
        _ => None,
    }
}

/// Python `responses_to_chat_request`.
pub fn responses_to_chat_request(data: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert(
        "model".to_string(),
        data.get("model").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "messages".to_string(),
        Value::Array(responses_to_chat_messages(data)),
    );
    if data.get("stream") == Some(&Value::Bool(true)) {
        body.insert("stream".to_string(), Value::Bool(true));
        body.insert("stream_options".to_string(), json!({"include_usage": true}));
    }
    if let Some(max_output) = data.get("max_output_tokens") {
        if positive_integer(max_output) {
            body.insert("max_completion_tokens".to_string(), max_output.clone());
        }
    }
    for name in ["temperature", "top_p"] {
        if let Some(value) = data.get(name) {
            if value.is_number() && !value.is_boolean() {
                body.insert(name.to_string(), value.clone());
            }
        }
    }
    let tools = responses_to_chat_tools(data.get("tools"));
    if !tools.is_empty() {
        body.insert("tools".to_string(), Value::Array(tools));
    }
    if let Some(tool_choice) = responses_to_chat_tool_choice(data.get("tool_choice")) {
        body.insert("tool_choice".to_string(), tool_choice);
    }
    if let Some(parallel) = data.get("parallel_tool_calls").and_then(Value::as_bool) {
        body.insert("parallel_tool_calls".to_string(), json!(parallel));
    }
    if let Some(reasoning) = data.get("reasoning").and_then(Value::as_object) {
        if let Some(effort) = reasoning
            .get("effort")
            .and_then(Value::as_str)
            .filter(|effort| !effort.is_empty())
        {
            body.insert("reasoning_effort".to_string(), json!(effort));
        }
    }
    body
}

/// Python `_chat_usage`.
fn chat_usage(usage: Option<&Value>) -> Value {
    let usage = usage.and_then(Value::as_object);
    let number = |name: &str| {
        usage
            .and_then(|usage| usage.get(name))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let mut translated = json!({
        "input_tokens": number("prompt_tokens"),
        "output_tokens": number("completion_tokens"),
        "total_tokens": number("total_tokens"),
    });
    if let Some(details) = usage
        .and_then(|usage| usage.get("prompt_tokens_details"))
        .and_then(Value::as_object)
    {
        translated["input_tokens_details"] = json!({
            "cached_tokens": details
                .get("cached_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        });
    }
    if let Some(details) = usage
        .and_then(|usage| usage.get("completion_tokens_details"))
        .and_then(Value::as_object)
    {
        translated["output_tokens_details"] = json!({
            "reasoning_tokens": details
                .get("reasoning_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        });
    }
    translated
}

/// Python `chat_to_responses_response`; `Err` is its `ValueError`.
/// One failed protocol translation: Python's `ValueError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslationError;

pub fn chat_to_responses_response(
    payload: &Value,
    model: &str,
    created_at: i64,
    response_id: &str,
) -> Result<Value, TranslationError> {
    let Some(payload) = payload.as_object() else {
        return Err(TranslationError);
    };
    if payload
        .get("error")
        .is_some_and(|error| matches!(error, Value::String(_) | Value::Object(_)) && truthy(error))
    {
        return Err(TranslationError);
    }
    let choice = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let message = choice.get("message").cloned().unwrap_or_default();
    let Some(message) = message.as_object() else {
        return Err(TranslationError);
    };
    let mut output = Vec::new();
    let text = responses_text(message.get("content"));
    if !text.is_empty() {
        output.push(json!({
            "type": "message",
            "id": format!("msg_{}", random_hex(12)),
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        }));
    }
    if let Some(Value::Array(calls)) = message.get("tool_calls") {
        for call in calls {
            let Some(call) = call.as_object() else {
                continue;
            };
            let Some(function) = call.get("function").and_then(Value::as_object) else {
                continue;
            };
            let Some(name) = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let arguments = arguments_or_empty(function.get("arguments"));
            let call_id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", random_hex(12)));
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{}", random_hex(12)),
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
                "status": "completed",
            }));
        }
    }
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str);
    let (status, incomplete) = match finish_reason {
        Some("length") => ("incomplete", Some(json!({"reason": "max_output_tokens"}))),
        Some("content_filter") => ("incomplete", Some(json!({"reason": "content_filter"}))),
        _ => ("completed", None),
    };
    let mut translated = json!({
        "id": response_id,
        "object": "response",
        "created_at": created_at,
        "status": status,
        "model": model,
        "output": output,
        "usage": chat_usage(payload.get("usage")),
    });
    if let Some(incomplete) = incomplete {
        translated["incomplete_details"] = incomplete;
    }
    Ok(translated)
}

/// Python `responses_requires_messages`: an image-bearing tool result needs
/// the Anthropic Messages protocol.
pub fn responses_requires_messages(data: &Map<String, Value>) -> bool {
    let Some(Value::Array(items)) = data.get("input") else {
        return false;
    };
    for item in items {
        let Some(item) = item.as_object() else {
            continue;
        };
        if item.get("type").and_then(Value::as_str) != Some("function_call_output") {
            continue;
        }
        for part in responses_output_parts(item.get("output")) {
            if part.get("type").and_then(Value::as_str) == Some("input_image") {
                return true;
            }
        }
    }
    false
}

fn responses_output_parts(output: Option<&Value>) -> Vec<Value> {
    match output {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Object(output)) => match output.get("content") {
            Some(Value::Array(content)) => content.clone(),
            _ => vec![Value::Object(output.clone())],
        },
        Some(output) => vec![output.clone()],
        None => vec![Value::Null],
    }
}

fn responses_image_block(image_url: Option<&Value>) -> Option<Value> {
    let image_url = match image_url {
        Some(Value::Object(image)) => image.get("url"),
        image_url => image_url,
    };
    let image_url = image_url
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())?;
    if let Some(rest) = image_url.strip_prefix("data:") {
        let (header, data) = rest.split_once(',')?;
        let (media_type, encoding) = header.split_once(';')?;
        if !media_type.starts_with("image/") || encoding != "base64" || data.is_empty() {
            return None;
        }
        return Some(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data},
        }));
    }
    if image_url.starts_with("http://") || image_url.starts_with("https://") {
        return Some(json!({
            "type": "image",
            "source": {"type": "url", "url": image_url},
        }));
    }
    None
}

fn responses_text_blocks(content: Option<&Value>) -> Vec<Value> {
    let Some(content) = content else {
        return Vec::new();
    };
    if let Value::String(text) = content {
        return vec![json!({"type": "text", "text": text})];
    }
    let Some(parts) = content.as_array() else {
        return Vec::new();
    };
    let mut blocks = Vec::new();
    for part in parts {
        match part {
            Value::String(text) => blocks.push(json!({"type": "text", "text": text})),
            Value::Object(part) => match part.get("type").and_then(Value::as_str) {
                Some("input_text" | "output_text" | "text") => {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        blocks.push(json!({"type": "text", "text": text}));
                    }
                }
                Some("input_image") => {
                    if let Some(block) = responses_image_block(part.get("image_url")) {
                        blocks.push(block);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    blocks
}

fn responses_tool_result_blocks(output: Option<&Value>) -> Vec<Value> {
    let mut blocks = Vec::new();
    for part in responses_output_parts(output) {
        match part {
            Value::String(text) => blocks.push(json!({"type": "text", "text": text})),
            Value::Object(part) => match part.get("type").and_then(Value::as_str) {
                Some("input_text" | "output_text" | "text") => {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        blocks.push(json!({"type": "text", "text": text}));
                    }
                }
                Some("input_image") => {
                    if let Some(block) = responses_image_block(part.get("image_url")) {
                        blocks.push(block);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    blocks
}

fn anthropic_tool_input(arguments: Option<&Value>) -> Value {
    match arguments {
        Some(Value::Object(arguments)) => Value::Object(arguments.clone()),
        Some(Value::String(arguments)) => serde_json::from_str::<Value>(arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({})),
        _ => json!({}),
    }
}

/// Python `responses_to_messages_tool_choice`.
fn responses_to_messages_tool_choice(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::String(value)) => match value.as_str() {
            "auto" => Some(json!({"type": "auto"})),
            "none" => Some(json!({"type": "none"})),
            "required" => Some(json!({"type": "any"})),
            _ => None,
        },
        Some(Value::Object(value)) => match value.get("type").and_then(Value::as_str) {
            Some("function") => value
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(|name| json!({"type": "tool", "name": name})),
            Some(kind @ ("auto" | "none" | "any")) => Some(json!({"type": kind})),
            _ => None,
        },
        _ => None,
    }
}

/// Python `responses_to_messages_request`.
pub fn responses_to_messages_request(data: &Map<String, Value>) -> Map<String, Value> {
    let mut system_parts = Vec::new();
    let mut messages: Vec<Value> = Vec::new();

    fn append_message(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
        if blocks.is_empty() {
            return;
        }
        if let Some(Value::Object(last)) = messages.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                let has_tool_result = role == "user"
                    && last
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|content| {
                            content.iter().any(|block| {
                                block.get("type").and_then(Value::as_str) == Some("tool_result")
                            })
                        });
                if has_tool_result {
                    messages.push(json!({"role": role, "content": blocks}));
                } else if let Some(Value::Array(content)) = last.get_mut("content") {
                    content.extend(blocks);
                }
                return;
            }
        }
        messages.push(json!({"role": role, "content": blocks}));
    }

    if let Some(instructions) = data.get("instructions").and_then(Value::as_str) {
        if !instructions.is_empty() {
            system_parts.push(instructions.to_string());
        }
    }
    if let Some(Value::Array(items)) = data.get("input") {
        for item in items {
            match item {
                Value::String(text) => append_message(
                    &mut messages,
                    "user",
                    vec![json!({"type": "text", "text": text})],
                ),
                Value::Object(item) => {
                    let kind = item.get("type").and_then(Value::as_str);
                    if kind == Some("message") || (kind.is_none() && item.contains_key("role")) {
                        match item.get("role").and_then(Value::as_str) {
                            Some("system" | "developer") => {
                                let text = responses_text(item.get("content"));
                                if !text.is_empty() {
                                    system_parts.push(text);
                                }
                            }
                            Some(role @ ("user" | "assistant")) => {
                                append_message(
                                    &mut messages,
                                    role,
                                    responses_text_blocks(item.get("content")),
                                );
                            }
                            _ => {}
                        }
                    } else if kind == Some("function_call") {
                        let (Some(call_id), Some(name)) = (
                            item.get("call_id").and_then(Value::as_str),
                            item.get("name").and_then(Value::as_str),
                        ) else {
                            continue;
                        };
                        append_message(
                            &mut messages,
                            "assistant",
                            vec![json!({
                                "type": "tool_use",
                                "id": call_id,
                                "name": name,
                                "input": anthropic_tool_input(item.get("arguments")),
                            })],
                        );
                    } else if kind == Some("function_call_output") {
                        let Some(call_id) = item.get("call_id").and_then(Value::as_str) else {
                            continue;
                        };
                        let mut blocks = responses_tool_result_blocks(item.get("output"));
                        if blocks.is_empty() {
                            blocks.push(json!({"type": "text", "text": ""}));
                        }
                        append_message(
                            &mut messages,
                            "user",
                            vec![json!({
                                "type": "tool_result",
                                "tool_use_id": call_id,
                                "content": blocks,
                            })],
                        );
                    }
                }
                _ => {}
            }
        }
    }
    let mut body = Map::new();
    body.insert(
        "model".to_string(),
        data.get("model").cloned().unwrap_or(Value::Null),
    );
    body.insert("messages".to_string(), Value::Array(messages));
    body.insert(
        "max_tokens".to_string(),
        data.get("max_output_tokens")
            .filter(|value| positive_integer(value))
            .cloned()
            .unwrap_or(json!(32768)),
    );
    if !system_parts.is_empty() {
        body.insert("system".to_string(), json!(system_parts.join("\n\n")));
    }
    if data.get("stream") == Some(&Value::Bool(true)) {
        body.insert("stream".to_string(), Value::Bool(true));
    }
    for name in ["temperature", "top_p"] {
        if let Some(value) = data.get(name) {
            if value.is_number() && !value.is_boolean() {
                body.insert(name.to_string(), value.clone());
            }
        }
    }
    let mut tools = Vec::new();
    if let Some(Value::Array(definitions)) = data.get("tools") {
        for tool in definitions {
            let Some(tool) = tool.as_object() else {
                continue;
            };
            if tool.get("type").and_then(Value::as_str) != Some("function") {
                continue;
            }
            let Some(name) = tool
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let mut definition = Map::new();
            definition.insert("name".to_string(), json!(name));
            if let Some(description) = tool.get("description").and_then(Value::as_str) {
                definition.insert("description".to_string(), json!(description));
            }
            if let Some(parameters) = tool.get("parameters").and_then(Value::as_object) {
                definition.insert(
                    "input_schema".to_string(),
                    Value::Object(parameters.clone()),
                );
            }
            tools.push(Value::Object(definition));
        }
    }
    if !tools.is_empty() {
        body.insert("tools".to_string(), Value::Array(tools));
    }
    if let Some(tool_choice) = responses_to_messages_tool_choice(data.get("tool_choice")) {
        body.insert("tool_choice".to_string(), tool_choice);
    }
    body
}

/// Python `_messages_usage`.
fn messages_usage(usage: Option<&Value>) -> Value {
    let usage = usage.and_then(Value::as_object);
    let number = |name: &str| {
        usage
            .and_then(|usage| usage.get(name))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let input_tokens = number("input_tokens");
    let cache_read = number("cache_read_input_tokens");
    let cache_write = number("cache_creation_input_tokens");
    let output_tokens = number("output_tokens");
    let total_input = input_tokens + cache_read + cache_write;
    let mut translated = json!({
        "input_tokens": total_input,
        "output_tokens": output_tokens,
        "total_tokens": total_input + output_tokens,
    });
    if cache_read > 0 {
        translated["input_tokens_details"] = json!({"cached_tokens": cache_read});
    }
    translated
}

/// Python `messages_to_responses_response`.
pub fn messages_to_responses_response(
    payload: &Value,
    model: &str,
    created_at: i64,
    response_id: &str,
) -> Result<Value, TranslationError> {
    let Some(payload) = payload.as_object() else {
        return Err(TranslationError);
    };
    if payload
        .get("error")
        .is_some_and(|error| matches!(error, Value::String(_) | Value::Object(_)) && truthy(error))
    {
        return Err(TranslationError);
    }
    let mut output = Vec::new();
    let mut texts = Vec::new();
    if let Some(Value::Array(content)) = payload.get("content") {
        for block in content {
            let Some(block) = block.as_object() else {
                continue;
            };
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        texts.push(text.to_string());
                    }
                }
                Some("tool_use") => {
                    let Some(name) = block
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                    else {
                        continue;
                    };
                    let arguments = arguments_or_empty(block.get("input"));
                    let call_id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", random_hex(12)));
                    output.push(json!({
                        "type": "function_call",
                        "id": format!("fc_{}", random_hex(12)),
                        "call_id": call_id,
                        "name": name,
                        "arguments": arguments,
                        "status": "completed",
                    }));
                }
                _ => {}
            }
        }
    }
    if !texts.is_empty() {
        output.insert(
            0,
            json!({
                "type": "message",
                "id": format!("msg_{}", random_hex(12)),
                "status": "completed",
                "role": "assistant",
                "content": [{"type": "output_text", "text": texts.join("\n"), "annotations": []}],
            }),
        );
    }
    let stop_reason = payload.get("stop_reason").and_then(Value::as_str);
    let (status, incomplete) = match stop_reason {
        Some("max_tokens") => ("incomplete", Some(json!({"reason": "max_output_tokens"}))),
        Some("refusal" | "sensitive") => ("incomplete", Some(json!({"reason": "content_filter"}))),
        _ => ("completed", None),
    };
    let mut translated = json!({
        "id": response_id,
        "object": "response",
        "created_at": created_at,
        "status": status,
        "model": model,
        "output": output,
        "usage": messages_usage(payload.get("usage")),
    });
    if let Some(incomplete) = incomplete {
        translated["incomplete_details"] = incomplete;
    }
    Ok(translated)
}

/// Python `json.dumps(value or {})` for a tool-call argument value.
fn arguments_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(arguments)) => arguments.clone(),
        Some(Value::Null) | None => "{}".to_string(),
        Some(value) => python_json_dumps(value),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

/// Python `secrets.token_hex(n)`.
pub(crate) fn random_hex(bytes: usize) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = Sha256::new();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update(COUNTER.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let digest = hasher.finalize();
    let mut output = String::new();
    for byte in digest.iter().take(bytes) {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

struct AdmissionGuard<'a> {
    state: &'a AppState,
    admission: Option<Admission>,
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if let (Some(gate), Some(admission)) = (self.state.gate.as_deref(), self.admission.take()) {
            gate.unregister_inflight(&admission.key_id, &admission.ctx);
            gate.release(&admission.key_id);
        }
    }
}

struct ResponsesContext<'a, 'dispatch> {
    state: &'a AppState,
    dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    model: &'a str,
    started_at: Instant,
    deadline: Instant,
    client_stream: bool,
    input_estimate: u64,
    key_id: Option<&'a str>,
    request_id: Option<&'a str>,
    http_request_id: &'a str,
    attribution: &'a str,
    origin: Option<String>,
}

/// Serve one Responses request.
pub fn handle_responses(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    admission: Option<Admission>,
) -> ChatResult {
    let dispatch = crate::server::ModelDispatch::new(state, request, stream);
    handle_responses_with_dispatch(state, request, stream, admission, &dispatch)
}

pub(crate) fn handle_responses_with_dispatch(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    admission: Option<Admission>,
    dispatch: &crate::server::ModelDispatch<'_>,
) -> ChatResult {
    let key_id = admission.as_ref().map(|value| value.key_id.clone());
    let request_id = key_id.as_ref().map(|_| random_hex(16));
    let attribution = if key_id.is_some() {
        "verified"
    } else {
        "absent"
    };
    let _guard = AdmissionGuard { state, admission };
    let body = match read_json_body(
        request,
        BodyPolicy::Share {
            max_request_bytes: state.config.share_max_request_bytes,
        },
    ) {
        Ok(Some(body)) => body,
        Ok(None) => {
            return ChatResult::Response(GatewayError::unsupported_responses_request().response())
        }
        Err(error) => return ChatResult::Response(error.response()),
    };
    if !valid_responses_request(&body) {
        return ChatResult::Response(GatewayError::unsupported_responses_request().response());
    }
    if responses_requires_messages(&body) {
        return handle_via_messages(
            state,
            &body,
            stream,
            key_id.as_deref(),
            request_id.as_deref(),
            request,
            attribution,
            dispatch,
        );
    }
    let chat_body = responses_to_chat_request(&body);
    let client_stream = chat_body.get("stream") == Some(&Value::Bool(true));
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let upstream_stream = client_stream
        || crate::server::nonstream_aggregate_allowed(
            state,
            "responses",
            &model,
            key_id.as_deref(),
        );
    let mut chat_body = chat_body;
    if upstream_stream && !client_stream {
        chat_body.insert("stream".to_string(), Value::Bool(true));
        chat_body
            .entry("stream_options".to_string())
            .or_insert_with(|| json!({"include_usage": true}));
    }
    let started_at = Instant::now();
    let deadline = dispatch.deadline(started_at);
    let origin = request
        .headers
        .get("Origin")
        .filter(|origin| state.config.allowed_origins.contains(*origin))
        .map(str::to_string);
    dispatch.track_usage(&model, client_stream, "responses", "daily", started_at);
    let context = ResponsesContext {
        state,
        dispatch,
        model: &model,
        started_at,
        deadline,
        client_stream,
        input_estimate: message_tokens(chat_body.get("messages")),
        key_id: key_id.as_deref(),
        request_id: request_id.as_deref(),
        http_request_id: &request.request_id,
        attribution,
        origin,
    };
    if client_stream {
        forward_stream(&context, stream, chat_body)
    } else if upstream_stream {
        forward_aggregate(&context, stream, chat_body, false)
    } else {
        forward_json(&context, chat_body, false)
    }
}

fn handle_via_messages(
    state: &AppState,
    body: &Map<String, Value>,
    stream: &mut TcpStream,
    key_id: Option<&str>,
    request_id: Option<&str>,
    request: &Request,
    attribution: &str,
    dispatch: &crate::server::ModelDispatch<'_>,
) -> ChatResult {
    let http_request_id = &request.request_id;
    let origin = request
        .headers
        .get("Origin")
        .filter(|origin| state.config.allowed_origins.contains(*origin))
        .map(str::to_string);
    let messages_body = responses_to_messages_request(body);
    let client_stream = messages_body.get("stream") == Some(&Value::Bool(true));
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let upstream_stream = client_stream
        || crate::server::nonstream_aggregate_allowed(state, "responses", &model, key_id);
    let mut messages_body = messages_body;
    if upstream_stream && !client_stream {
        messages_body.insert("stream".to_string(), Value::Bool(true));
    }
    let started_at = Instant::now();
    let deadline = dispatch.deadline(started_at);
    dispatch.track_usage(&model, client_stream, "responses", "daily", started_at);
    let context = ResponsesContext {
        state,
        dispatch,
        model: &model,
        started_at,
        deadline,
        client_stream,
        input_estimate: message_tokens(messages_body.get("messages")),
        key_id,
        request_id,
        http_request_id,
        attribution,
        origin,
    };
    if client_stream {
        forward_messages_stream(&context, stream, messages_body)
    } else if upstream_stream {
        forward_aggregate(&context, stream, messages_body, true)
    } else {
        forward_json(&context, messages_body, true)
    }
}

fn record_usage(
    context: &ResponsesContext<'_, '_>,
    status: &str,
    usage: Option<&Value>,
    output_estimate: u64,
) {
    record_usage_with_first_token(context, status, usage, output_estimate, None);
}

fn record_usage_with_first_token(
    context: &ResponsesContext<'_, '_>,
    status: &str,
    usage: Option<&Value>,
    output_estimate: u64,
    first_token_ms: Option<u64>,
) {
    context.dispatch.record_usage(UsageRecord {
        model: context.model,
        stream: context.client_stream,
        started_at: context.started_at,
        usage,
        input_estimate: context.input_estimate,
        output_estimate,
        status,
        protocol: Some("responses"),
        key_id: context.key_id,
        request_id: crate::ledger::request_id(
            context.request_id,
            context.http_request_id,
            context.state.config.desktop_instance,
        ),
        attribution: context.attribution,
        first_token_ms,
    });
}

fn finish_client_disconnected(context: &ResponsesContext<'_, '_>) -> ChatResult {
    context.dispatch.record_usage(UsageRecord {
        model: context.model,
        stream: context.client_stream,
        started_at: context.started_at,
        usage: None,
        input_estimate: if context.dispatch.sent_any() {
            context.input_estimate
        } else {
            0
        },
        output_estimate: 0,
        status: "client_disconnected",
        protocol: Some("responses"),
        key_id: context.key_id,
        request_id: crate::ledger::request_id(
            context.request_id,
            context.http_request_id,
            context.state.config.desktop_instance,
        ),
        attribution: context.attribution,
        first_token_ms: None,
    });
    ChatResult::ClientDisconnected
}

fn record_translated_usage(
    context: &ResponsesContext<'_, '_>,
    translated: &Value,
    usage: Option<&Value>,
    status: &str,
) {
    let output_chars = output_text_chars(translated);
    let output_estimate = if status == "ok" && output_chars > 0 {
        (output_chars / 4).max(1)
    } else {
        output_chars / 4
    };
    record_usage(context, status, usage, output_estimate);
}

fn observed_ledger_usage(via_messages: bool, usage: Option<&Value>) -> Option<Value> {
    let usage = usage?;
    if via_messages {
        let fields = crate::ledger::anthropic_usage_fields(Some(usage), true, true);
        if !fields.is_empty() {
            return Some(crate::ledger::usage_fields_to_json(&fields));
        }
    }
    crate::ledger::merge_usage_snapshots(None, usage)
}

fn output_text_chars(translated: &Value) -> u64 {
    let mut chars = 0u64;
    if let Some(output) = translated.get("output").and_then(Value::as_array) {
        for item in output {
            if let Some(content) = item.get("content").and_then(Value::as_array) {
                for part in content {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        chars += text.chars().count() as u64;
                    }
                }
            }
        }
    }
    chars
}

fn log_final_failure(context: &ResponsesContext<'_, '_>, stats: &AttemptStats, result: &ChatResult) {
    let Some(final_status) = result.final_failure_status() else {
        return;
    };
    context.state.event_log.final_failure(FinalFailure {
        request_id: context.http_request_id,
        protocol: "responses",
        final_status,
        stats: *stats,
        started_at: context.started_at,
    });
}

fn forward_json(
    context: &ResponsesContext<'_, '_>,
    request_body: Map<String, Value>,
    via_messages: bool,
) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_json_inner(context, request_body, via_messages, &mut stats);
    log_final_failure(context, &stats, &result);
    result
}

fn forward_json_inner(
    context: &ResponsesContext<'_, '_>,
    request_body: Map<String, Value>,
    via_messages: bool,
    stats: &mut AttemptStats,
) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    let upstream_path = if via_messages {
        "/api/v1/messages"
    } else {
        "/api/chat/completions"
    };
    let extra_headers = if via_messages {
        vec![("Anthropic-Version".to_string(), "2023-06-01".to_string())]
    } else {
        Vec::new()
    };
    loop {
        if Instant::now() >= context.deadline {
            record_usage(context, "request_deadline_exceeded", None, 0);
            return ChatResult::Response(last.deadline_error().response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            record_usage(context, "upstream_attempt_budget_exhausted", None, 0);
            return ChatResult::Response(reauth::final_error(&last, &retry_state).response());
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let attempt = post_compat(
            context.dispatch,
            upstream_path,
            &serde_json::to_vec(&Value::Object(request_body.clone())).unwrap_or_default(),
            false,
            context.deadline,
            &extra_headers,
        );
        let attempt_elapsed = context.dispatch.attempt_elapsed(attempt_started);
        let (mut response, credential) = match attempt {
            Ok(response) => response,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => continue,
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                }
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        let status = response.status;
        if status != 200 {
            match reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            ) {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    return finish_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return ChatResult::Written {
                        close: true,
                        failed: false,
                    };
                }
                StatusAction::Final {
                    error,
                    status,
                    deadline_exceeded,
                } => {
                    let ledger_status = if deadline_exceeded {
                        "request_deadline_exceeded".to_string()
                    } else {
                        status
                            .map(upstream_status_name)
                            .unwrap_or_else(|| "request_deadline_exceeded".to_string())
                    };
                    record_usage(context, &ledger_status, None, 0);
                    return ChatResult::Response(error.response());
                }
            }
        }
        let raw = match response.body.read_all() {
            Ok(raw) => raw,
            Err(failure) => {
                last.record_transport(failure);
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        let payload: Value = match serde_json::from_slice(&raw) {
            Ok(payload) => payload,
            Err(_) => {
                record_usage(context, "unexpected_upstream_response", None, 0);
                return ChatResult::Response(
                    GatewayError::new(502, "unexpected_upstream_response", "chat2api_error")
                        .response(),
                );
            }
        };
        let translated = if via_messages {
            messages_to_responses_response(
                &payload,
                context.model,
                unix_seconds(),
                &format!("resp_{}", random_hex(12)),
            )
        } else {
            chat_to_responses_response(
                &payload,
                context.model,
                unix_seconds(),
                &format!("resp_{}", random_hex(12)),
            )
        };
        let Ok(translated) = translated else {
            record_usage(context, "unexpected_upstream_response", None, 0);
            return ChatResult::Response(
                GatewayError::new(502, "unexpected_upstream_response", "chat2api_error").response(),
            );
        };
        let ledger_usage = observed_ledger_usage(via_messages, payload.get("usage"));
        let valid_business = if via_messages {
            payload
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| !content.is_empty())
        } else {
            payload
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|choices| !choices.is_empty())
        };
        if valid_business {
            context
                .state
                .proxy
                .record_business_success(context.http_request_id, "responses_completion", Some(200));
        }
        record_translated_usage(context, &translated, ledger_usage.as_ref(), "ok");
        return ChatResult::Response(Response::json(200, &translated));
    }
}

fn forward_aggregate(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
    via_messages: bool,
) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_aggregate_inner(context, stream, request_body, via_messages, &mut stats);
    finish_aggregate(context, stream, &stats, result)
}

fn finish_aggregate(
    context: &ResponsesContext<'_, '_>,
    stream: &TcpStream,
    stats: &AttemptStats,
    result: ChatResult,
) -> ChatResult {
    log_final_failure(context, stats, &result);
    // Aggregation has not written any bytes yet. Log the upstream outcome
    // first, but do not send the buffered response after cancellation.
    if matches!(result, ChatResult::Response(_))
        && peer_disconnected_nonblocking_preserving_timeout(stream)
    {
        return ChatResult::ClientDisconnected;
    }
    result
}

fn forward_aggregate_inner(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
    via_messages: bool,
    stats: &mut AttemptStats,
) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    let upstream_path = if via_messages {
        "/api/v1/messages"
    } else {
        "/api/chat/completions"
    };
    let extra_headers = if via_messages {
        vec![("Anthropic-Version".to_string(), "2023-06-01".to_string())]
    } else {
        Vec::new()
    };
    loop {
        if Instant::now() >= context.deadline {
            record_usage(context, "request_deadline_exceeded", None, 0);
            return ChatResult::Response(last.deadline_error().response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            record_usage(context, "upstream_attempt_budget_exhausted", None, 0);
            return ChatResult::Response(reauth::final_error(&last, &retry_state).response());
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let attempt = post_compat(
            context.dispatch,
            upstream_path,
            &serde_json::to_vec(&Value::Object(request_body.clone())).unwrap_or_default(),
            true,
            context.deadline,
            &extra_headers,
        );
        let attempt_elapsed = context.dispatch.attempt_elapsed(attempt_started);
        let (response, credential) = match attempt {
            Ok(response) => response,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => continue,
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                }
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        let status = response.status;
        if status != 200 {
            match reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            ) {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    return finish_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return ChatResult::Written {
                        close: true,
                        failed: false,
                    };
                }
                StatusAction::Final {
                    error,
                    status,
                    deadline_exceeded,
                } => {
                    let ledger_status = if deadline_exceeded {
                        "request_deadline_exceeded".to_string()
                    } else {
                        status
                            .map(upstream_status_name)
                            .unwrap_or_else(|| "request_deadline_exceeded".to_string())
                    };
                    record_usage(context, &ledger_status, None, 0);
                    return ChatResult::Response(error.response());
                }
            }
        }
        let mut aggregator = ChatCompletionAggregator::new(Some(context.model));
        let reader = StreamReader::start(response.body);
        let mut data = None;
        let mut status = "ok".to_string();
        let mut exception = None;
        loop {
            if peer_disconnected_nonblocking_preserving_timeout(stream) {
                status = "client_disconnected".to_string();
                break;
            }
            match reader.next_item(Duration::from_millis(50)) {
                NextItem::Timeout => continue,
                NextItem::End => {
                    match aggregator.finish() {
                        Ok(value) => {
                            if peer_disconnected_nonblocking_preserving_timeout(stream) {
                                status = "client_disconnected".to_string();
                            } else {
                                data = Some(value);
                            }
                        }
                        Err(failure) => {
                            status = aggregate_status(&failure).to_string();
                            if let AggregateFailure::ExplicitError(message) = failure {
                                exception = Some(message);
                            }
                        }
                    }
                    break;
                }
                NextItem::Error(error) => {
                    status = if error.timed_out {
                        "upstream_timeout".to_string()
                    } else {
                        "upstream_read_error".to_string()
                    };
                    exception = Some(error.name.to_string());
                    break;
                }
                NextItem::Line(line) => {
                    if let Err(failure) = aggregator.feed_line(&line_text(&line)) {
                        status = aggregate_status(&failure).to_string();
                        if let AggregateFailure::ExplicitError(message) = failure {
                            exception = Some(message);
                        }
                        break;
                    }
                }
            }
        }
        reader.cancel();
        drop(reader);
        if let Some(data) = data {
            let translated = if via_messages {
                messages_to_responses_response(
                    &data,
                    context.model,
                    unix_seconds(),
                    &format!("resp_{}", random_hex(12)),
                )
            } else {
                chat_to_responses_response(
                    &data,
                    context.model,
                    unix_seconds(),
                    &format!("resp_{}", random_hex(12)),
                )
            };
            let Ok(translated) = translated else {
                context.state.proxy.observe_business_failure(None);
                let ledger_usage = observed_ledger_usage(via_messages, aggregator.usage());
                record_usage(
                    context,
                    "unexpected_upstream_response",
                    ledger_usage.as_ref(),
                    aggregator.output_estimate(),
                );
                return ChatResult::Response(
                    GatewayError::new(502, "unexpected_upstream_response", "chat2api_error")
                        .response(),
                );
            };
            let ledger_usage = observed_ledger_usage(via_messages, data.get("usage"));
            if translated["status"] == "completed" {
                context.state.proxy.record_business_success(
                    context.http_request_id,
                    "responses_completion",
                    Some(200),
                );
            }
            record_translated_usage(context, &translated, ledger_usage.as_ref(), "ok");
            return ChatResult::Response(Response::json(200, &translated));
        }
        if status == "client_disconnected" {
            let ledger_usage = observed_ledger_usage(via_messages, aggregator.usage());
            record_usage(
                context,
                "client_disconnected",
                ledger_usage.as_ref(),
                aggregator.output_estimate(),
            );
            return ChatResult::ClientDisconnected;
        }
        let summary = exception
            .as_deref()
            .and_then(crate::upstream_fault::summarize_error_text);
        context
            .state
            .proxy
            .observe_business_failure(summary.as_deref());
        let ledger_usage = observed_ledger_usage(via_messages, aggregator.usage());
        record_usage(
            context,
            &format!("aggregate_{status}"),
            ledger_usage.as_ref(),
            aggregator.output_estimate(),
        );
        return ChatResult::Response(aggregate_failure_response(&status, exception.as_deref()));
    }
}

fn aggregate_status(failure: &AggregateFailure) -> &'static str {
    match failure {
        AggregateFailure::BadFrame => "upstream_bad_frame",
        AggregateFailure::ExplicitError(_) => "upstream_explicit_error",
        AggregateFailure::MissingTerminal => "upstream_missing_terminal",
    }
}

fn aggregate_failure_response(status: &str, exception: Option<&str>) -> Response {
    match status {
        "upstream_timeout" => GatewayError::upstream_timeout()
            .with_detail(json!({"reason": "upstream_timeout"}))
            .response(),
        "upstream_explicit_error" => {
            GatewayError::new(502, "Upstream request failed", "upstream_explicit_error")
                .with_detail(json!({
                    "reason": "upstream_explicit_error",
                    "upstream_message": exception,
                }))
                .response()
        }
        "upstream_bad_frame" => GatewayError::new(
            502,
            "Upstream returned an invalid SSE frame",
            "upstream_stream_error",
        )
        .with_detail(json!({"reason": "upstream_bad_frame"}))
        .response(),
        "upstream_missing_terminal" => GatewayError::new(
            502,
            "Upstream stream ended without a complete terminal",
            "upstream_stream_error",
        )
        .with_detail(json!({"reason": "upstream_missing_terminal"}))
        .response(),
        _ => GatewayError::new(502, "Upstream stream failed", "upstream_stream_error")
            .with_detail(json!({
                "reason": "upstream_read_error",
                "exception": exception,
            }))
            .response(),
    }
}

fn forward_stream(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
) -> ChatResult {
    forward_stream_with(
        context,
        stream,
        request_body,
        "/api/chat/completions",
        Vec::new(),
        false,
    )
}

fn forward_messages_stream(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
) -> ChatResult {
    forward_stream_with(
        context,
        stream,
        request_body,
        "/api/v1/messages",
        vec![("Anthropic-Version".to_string(), "2023-06-01".to_string())],
        true,
    )
}

fn forward_stream_with(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
    upstream_path: &str,
    extra_headers: Vec<(String, String)>,
    via_messages: bool,
) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_stream_with_inner(
        context,
        stream,
        request_body,
        upstream_path,
        extra_headers,
        via_messages,
        &mut stats,
    );
    log_final_failure(context, &stats, &result);
    result
}

fn forward_stream_with_inner(
    context: &ResponsesContext<'_, '_>,
    stream: &mut TcpStream,
    request_body: Map<String, Value>,
    upstream_path: &str,
    extra_headers: Vec<(String, String)>,
    via_messages: bool,
    stats: &mut AttemptStats,
) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    let created_at = unix_seconds();
    let response_id = format!("resp_{}", random_hex(12));
    let created = json!({
        "type": "response.created",
        "response": {
            "id": response_id,
            "object": "response",
            "created_at": created_at,
            "status": "in_progress",
            "model": context.model,
            "output": [],
        },
    });
    let created_event = encode_sse_event("response.created", &created);
    loop {
        if Instant::now() >= context.deadline {
            record_usage(context, "request_deadline_exceeded", None, 0);
            return ChatResult::Response(last.deadline_error().response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            record_usage(context, "upstream_attempt_budget_exhausted", None, 0);
            return ChatResult::Response(reauth::final_error(&last, &retry_state).response());
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let attempt = post_compat(
            context.dispatch,
            upstream_path,
            &serde_json::to_vec(&Value::Object(request_body.clone())).unwrap_or_default(),
            true,
            context.deadline,
            &extra_headers,
        );
        let attempt_elapsed = context.dispatch.attempt_elapsed(attempt_started);
        let (response, credential) = match attempt {
            Ok(response) => response,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => continue,
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                }
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        let status = response.status;
        if status != 200 {
            match reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            ) {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    return finish_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return ChatResult::Written {
                        close: true,
                        failed: false,
                    };
                }
                StatusAction::Final {
                    error,
                    status,
                    deadline_exceeded,
                } => {
                    let ledger_status = if deadline_exceeded {
                        "request_deadline_exceeded".to_string()
                    } else {
                        status
                            .map(upstream_status_name)
                            .unwrap_or_else(|| "request_deadline_exceeded".to_string())
                    };
                    record_usage(context, &ledger_status, None, 0);
                    return ChatResult::Response(error.response());
                }
            }
        }
        let diagnostic = context.state.event_log.local_model_stream(
            &context.state.config,
            context.http_request_id,
            stats.physical_attempts,
            &response.headers,
        );
        let mut translator = ResponsesStreamTranslator::new(
            context.model.to_string(),
            response_id.clone(),
            created_at,
            via_messages,
            context.http_request_id.to_string(),
        );
        let reader = StreamReader::start(response.body);
        let mut state = ResponsesStreamState::new(created_event.clone());
        let first_byte_deadline = context.dispatch.first_deadline(context.deadline);
        loop {
            if peer_disconnected_nonblocking_preserving_timeout(stream) {
                state.status = "client_disconnected".to_string();
                break;
            }
            if Instant::now() >= context.deadline {
                state.status = "request_deadline_exceeded".to_string();
                state.failure = Some(ResponsesStreamFailure::local(
                    "request_deadline_exceeded",
                    "Upstream request exceeded the total request budget.",
                    json!({"reason": "request_deadline_exceeded"}),
                    false,
                ));
                break;
            }
            if !state.committed && Instant::now() >= first_byte_deadline {
                state.status = "upstream_first_byte_timeout".to_string();
                state.failure = Some(ResponsesStreamFailure::local(
                    "upstream_first_byte_timeout",
                    UPSTREAM_FIRST_BYTE_TIMEOUT,
                    json!({"reason": "upstream_first_byte_timeout"}),
                    true,
                ));
                break;
            }
            match reader.next_item(Duration::from_millis(50)) {
                NextItem::Timeout => continue,
                NextItem::End => {
                    for (name, payload) in translator.finish() {
                        if !handle_responses_stream_event(
                            stream, context, &mut state, &name, &payload,
                        ) {
                            break;
                        }
                        if state.terminal {
                            break;
                        }
                    }
                    break;
                }
                NextItem::Error(error) => {
                    if error.timed_out && !state.committed {
                        state.status = "upstream_first_byte_timeout".to_string();
                        state.failure = Some(ResponsesStreamFailure::local(
                            "upstream_first_byte_timeout",
                            UPSTREAM_FIRST_BYTE_TIMEOUT,
                            json!({"reason": "upstream_first_byte_timeout"}),
                            true,
                        ));
                    } else if error.timed_out && Instant::now() >= context.deadline {
                        state.status = "request_deadline_exceeded".to_string();
                        state.failure = Some(ResponsesStreamFailure::local(
                            "request_deadline_exceeded",
                            "Upstream request exceeded the total request budget.",
                            json!({"reason": "request_deadline_exceeded"}),
                            false,
                        ));
                    } else {
                        state.status = "upstream_read_error".to_string();
                        state.failure = Some(ResponsesStreamFailure::local(
                            "upstream_read_error",
                            UPSTREAM_READ_ERROR,
                            json!({
                                "reason": "upstream_read_error",
                                "exception": error.name,
                            }),
                            true,
                        ));
                    }
                    break;
                }
                NextItem::Line(line) => {
                    for (name, payload) in translator.feed_line(&line_text(&line)) {
                        if !handle_responses_stream_event(
                            stream, context, &mut state, &name, &payload,
                        ) {
                            break;
                        }
                        if state.terminal {
                            break;
                        }
                    }
                    if state.status == "client_disconnected" || state.terminal {
                        break;
                    }
                }
            }
        }
        let body_end = reader.body_end_evidence();
        reader.cancel();
        drop(reader);
        if let Some(diagnostic) = diagnostic {
            diagnostic.record(ModelStreamEnd {
                protocol: ModelStreamProtocol::Responses,
                outcome: state.diagnostic_outcome(),
                body: body_end,
                markers: translator.terminal_markers(),
                output: state.output,
            });
        }
        let ledger_usage = translator.ledger_usage();
        if state.status == "client_disconnected" {
            record_stream_usage(
                context,
                &state.status,
                ledger_usage.as_ref(),
                state.output_chars,
                state.first_token_ms,
            );
            return ChatResult::ClientDisconnected;
        }
        if !state.committed {
            if state
                .failure
                .as_ref()
                .is_some_and(|failure| failure.retryable)
            {
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Stream,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    context.state.proxy.observe_business_failure(None);
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => {}
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                    continue;
                }
            }
            record_stream_usage(
                context,
                &state.status,
                ledger_usage.as_ref(),
                state.output_chars,
                state.first_token_ms,
            );
            return ChatResult::Response(precommit_stream_error_response(&state, context));
        }
        if !state.failure_written
            && state.status != "ok"
            && state.status != "incomplete"
            && !context.dispatch.delivery_failed()
        {
            let failure = state.failure.clone().unwrap_or_else(|| {
                ResponsesStreamFailure::local(
                    "upstream_stream_error",
                    UPSTREAM_STREAM_ERROR,
                    json!({"reason": "upstream_stream_error"}),
                    false,
                )
            });
            let payload = response_failed_payload(
                &response_id,
                created_at,
                context.model,
                context.http_request_id,
                &failure,
            );
            if peer_disconnected_nonblocking_preserving_timeout(stream)
                || write_sse_event(stream, "response.failed", &payload).is_err()
            {
                context.dispatch.mark_delivery_failed();
            } else {
                state.failure_written = true;
            }
        }
        record_stream_usage(
            context,
            &state.status,
            ledger_usage.as_ref(),
            state.output_chars,
            state.first_token_ms,
        );
        return ChatResult::Written {
            close: true,
            failed: state.status != "ok",
        };
    }
}

#[derive(Clone)]
struct ResponsesStreamFailure {
    code: String,
    message: String,
    detail: Value,
    retryable: bool,
}

impl ResponsesStreamFailure {
    fn from_payload(payload: &Value) -> Self {
        let error = payload
            .get("response")
            .and_then(|response| response.get("error"));
        let code = error
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("upstream_stream_error")
            .to_string();
        let message = error
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Upstream stream failed")
            .to_string();
        let mut detail = error
            .and_then(|error| error.get("detail"))
            .cloned()
            .unwrap_or_else(|| json!({"reason": code}));
        if let Some(object) = detail.as_object_mut() {
            object
                .entry("reason".to_string())
                .or_insert_with(|| json!(code));
        }
        Self {
            retryable: matches!(
                code.as_str(),
                "upstream_eof_without_done" | "upstream_eof_without_message_stop"
            ),
            code,
            message,
            detail,
        }
    }

    fn local(code: &str, message: impl Into<String>, detail: Value, retryable: bool) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            detail,
            retryable,
        }
    }
}

struct ResponsesStreamState {
    committed: bool,
    first_token_ms: Option<u64>,
    output: StreamOutputTiming,
    prelude: Vec<u8>,
    status: String,
    output_chars: u64,
    terminal: bool,
    failure: Option<ResponsesStreamFailure>,
    failure_written: bool,
}

impl ResponsesStreamState {
    fn new(prelude: Vec<u8>) -> Self {
        Self {
            committed: false,
            first_token_ms: None,
            output: StreamOutputTiming::default(),
            prelude,
            status: "ok".to_string(),
            output_chars: 0,
            terminal: false,
            failure: None,
            failure_written: false,
        }
    }

    fn diagnostic_outcome(&self) -> &'static str {
        // Status can be read from a translated JSON event; emit only known
        // gateway outcomes, never diagnostic text from the upstream payload.
        const OUTCOMES: &[&str] = &[
            "ok",
            "incomplete",
            "client_disconnected",
            "request_deadline_exceeded",
            "upstream_first_byte_timeout",
            "upstream_read_error",
            "upstream_prelude_overflow",
            "upstream_stream_error",
            "upstream_eof_without_done",
            "upstream_eof_without_message_stop",
        ];
        OUTCOMES
            .iter()
            .copied()
            .find(|outcome| *outcome == self.status)
            .unwrap_or("upstream_error")
    }
}

/// Process one translated Responses event.
///
/// The 200 head and the staged `response.created`/prelude are written only at
/// the first substantive event (`response.output_text.delta` or
/// `response.function_call_arguments.delta`) or a successful terminal event. A
/// failure before that point stays a pre-commit HTTP error, so it can be retried
/// without the client seeing a 200; after commit the failure is one in-band
/// `response.failed` event and the stream stops without a success terminal.
fn handle_responses_stream_event(
    stream: &mut TcpStream,
    context: &ResponsesContext<'_, '_>,
    state: &mut ResponsesStreamState,
    name: &str,
    payload: &Value,
) -> bool {
    if name == "response.failed" {
        if let Some(message) = payload
            .pointer("/response/error/detail/upstream_message")
            .and_then(Value::as_str)
        {
            context.state.proxy.observe_explicit_outage(message);
        }
    }
    update_stream_status(
        name,
        payload,
        &mut state.status,
        &mut state.output_chars,
        &mut state.terminal,
    );
    let terminal = matches!(
        name,
        "response.completed" | "response.incomplete" | "response.failed"
    );
    let substantive = matches!(
        name,
        "response.output_text.delta" | "response.function_call_arguments.delta"
    );
    let has_output = substantive
        && payload
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.is_empty());
    let upstream_error = name == "response.failed";
    if upstream_error && !state.committed {
        state.failure = Some(ResponsesStreamFailure::from_payload(payload));
        state.terminal = true;
        return false;
    }
    if peer_disconnected_nonblocking_preserving_timeout(stream) {
        if upstream_error {
            // Retain the observed error without claiming its frame was sent.
            context.dispatch.mark_delivery_failed();
            state.terminal = true;
            return true;
        }
        state.status = "client_disconnected".to_string();
        return false;
    }
    let event = encode_sse_event(name, payload);
    if state.committed {
        if write_chunk(stream, &event).is_err() {
            if upstream_error {
                context.dispatch.mark_delivery_failed();
                state.terminal = true;
                return true;
            }
            state.status = "client_disconnected".to_string();
            context.dispatch.capture_write_failed();
            return false;
        }
        context.dispatch.capture_stream_event(&event);
        if has_output {
            state.output.observe(context.started_at);
        }
        state.failure_written |= upstream_error;
        state.terminal |= terminal;
        return true;
    }
    if substantive || terminal {
        if !commit_responses_stream(stream, context, state, substantive) {
            state.status = "client_disconnected".to_string();
            return false;
        }
        if write_chunk(stream, &event).is_err() {
            state.status = "client_disconnected".to_string();
            context.dispatch.capture_write_failed();
            return false;
        }
        context.dispatch.capture_stream_event(&event);
        if has_output {
            state.output.observe(context.started_at);
        }
        state.terminal |= terminal;
        return true;
    }
    state.prelude.extend_from_slice(&event);
    if state.prelude.len() > PRELUDE_MAX_BYTES {
        state.status = "upstream_prelude_overflow".to_string();
        state.failure = Some(ResponsesStreamFailure::local(
            "upstream_prelude_overflow",
            UPSTREAM_PRELUDE_OVERFLOW,
            json!({"reason": "upstream_prelude_overflow"}),
            false,
        ));
        state.terminal = true;
        return false;
    }
    true
}

fn commit_responses_stream(
    stream: &mut TcpStream,
    context: &ResponsesContext<'_, '_>,
    state: &mut ResponsesStreamState,
    record_first_token: bool,
) -> bool {
    state.committed = true;
    let mut headers = vec![
        ("Content-Type".to_string(), "text/event-stream".to_string()),
        ("Cache-Control".to_string(), "no-store".to_string()),
        (
            "X-Request-Id".to_string(),
            context.http_request_id.to_string(),
        ),
        ("Connection".to_string(), "close".to_string()),
    ];
    if let Some(origin) = &context.origin {
        headers.push(("Access-Control-Allow-Origin".to_string(), origin.clone()));
    }
    if write_response_head(stream, 200, &headers).is_err() {
        context.dispatch.capture_write_failed();
        return false;
    }
    let prelude = std::mem::take(&mut state.prelude);
    if write_chunk(stream, &prelude).is_err() {
        context.dispatch.capture_write_failed();
        return false;
    }
    context.dispatch.capture_stream_event(&prelude);
    if record_first_token {
        crate::ledger::mark_first_token(context.started_at, &mut state.first_token_ms);
    }
    true
}

fn precommit_stream_error_response(
    state: &ResponsesStreamState,
    context: &ResponsesContext<'_, '_>,
) -> Response {
    let failure = state.failure.as_ref();
    let code = failure
        .map(|failure| failure.code.as_str())
        .unwrap_or("upstream_stream_error");
    let reason = failure
        .and_then(|failure| failure.detail.get("reason").and_then(Value::as_str))
        .unwrap_or(code);
    let message = failure
        .map(|failure| failure.message.as_str())
        .unwrap_or("Upstream stream failed");
    let mut detail = failure
        .map(|failure| failure.detail.clone())
        .unwrap_or_else(|| json!({"reason": reason}));
    if let Some(object) = detail.as_object_mut() {
        object
            .entry("reason".to_string())
            .or_insert_with(|| json!(reason));
        object
            .entry("request_id".to_string())
            .or_insert_with(|| json!(context.http_request_id));
    }
    match reason {
        "upstream_first_byte_timeout" => GatewayError::upstream_timeout()
            .with_detail(detail)
            .response(),
        "request_deadline_exceeded" => GatewayError::request_deadline_exceeded(None)
            .with_detail(detail)
            .response(),
        _ => GatewayError::new(502, message, "upstream_stream_error")
            .with_detail(detail)
            .response(),
    }
}

fn response_failed_payload(
    response_id: &str,
    created_at: i64,
    model: &str,
    request_id: &str,
    failure: &ResponsesStreamFailure,
) -> Value {
    let mut detail = failure.detail.clone();
    if let Some(object) = detail.as_object_mut() {
        object
            .entry("reason".to_string())
            .or_insert_with(|| json!(failure.code));
        object
            .entry("request_id".to_string())
            .or_insert_with(|| json!(request_id));
    }
    let mut error = GatewayError::new(502, failure.message.clone(), failure.code.clone())
        .with_detail(detail)
        .object();
    if let Some(object) = error.as_object_mut() {
        object.insert("request_id".to_string(), json!(request_id));
    }
    json!({
        "type": "response.failed",
        "response": {
            "id": response_id,
            "object": "response",
            "created_at": created_at,
            "status": "failed",
            "model": model,
            "output": [],
            "error": error,
        },
    })
}

fn record_stream_usage(
    context: &ResponsesContext<'_, '_>,
    status: &str,
    usage: Option<&Value>,
    output_chars: u64,
    first_token_ms: Option<u64>,
) {
    if status == "ok" {
        context
            .state
            .proxy
            .record_business_success(context.http_request_id, "responses_stream", Some(200));
    } else if status != "client_disconnected" && status != "incomplete" {
        let class = match status {
            "request_deadline_exceeded" | "upstream_first_byte_timeout" => {
                crate::upstream_fault::FaultClass::Timeout
            }
            "upstream_read_error" => crate::upstream_fault::FaultClass::NetworkError,
            _ => crate::upstream_fault::FaultClass::StreamError,
        };
        context
            .state
            .proxy
            .record_business_failure(class, None, None);
    }
    let output_estimate = if status == "ok" {
        (output_chars / 4).max(1)
    } else {
        output_chars / 4
    };
    record_usage_with_first_token(
        context,
        status,
        usage,
        output_estimate,
        first_token_ms,
    );
}

fn update_stream_status(
    name: &str,
    payload: &Value,
    status: &mut String,
    output_chars: &mut u64,
    terminal: &mut bool,
) {
    match name {
        "response.output_text.delta" | "response.function_call_arguments.delta" => {
            if let Some(delta) = payload.get("delta").and_then(Value::as_str) {
                *output_chars += delta.chars().count() as u64;
            }
        }
        "response.completed" | "response.incomplete" => {
            *status = if name == "response.completed" {
                "ok".to_string()
            } else {
                "incomplete".to_string()
            };
            *terminal = true;
        }
        "response.failed" => {
            let code = payload
                .get("response")
                .and_then(|response| response.get("error"))
                .and_then(|error| error.get("code"))
                .and_then(Value::as_str);
            *status = code.unwrap_or("upstream_error").to_string();
            *terminal = true;
        }
        _ => {}
    }
}

fn encode_sse_event(name: &str, payload: &Value) -> Vec<u8> {
    let mut event = format!("event: {name}\ndata: ");
    event.push_str(&serde_json::to_string(payload).unwrap_or_default());
    event.push_str("\n\n");
    event.into_bytes()
}

fn write_sse_event(stream: &mut TcpStream, name: &str, payload: &Value) -> std::io::Result<()> {
    write_chunk(stream, &encode_sse_event(name, payload))
}

fn upstream_status_name(status: u16) -> String {
    if status == 401 {
        "reauthentication_required".to_string()
    } else {
        format!("HTTP{status}")
    }
}

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

// The stream translator is added by acceptance 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamMode {
    Chat,
    Messages,
}

struct ToolSlot {
    id: String,
    call_id: String,
    name: String,
    arguments: String,
    sent: usize,
    added: bool,
    output_index: Option<usize>,
}

enum BlockSlot {
    Text {
        id: String,
        output_index: usize,
        text: String,
        done: bool,
    },
    Tool {
        id: String,
        call_id: String,
        name: String,
        arguments: String,
        output_index: usize,
        done: bool,
    },
}

/// Translates one upstream SSE stream into Responses events.
pub struct ResponsesStreamTranslator {
    model: String,
    response_id: String,
    created_at: i64,
    request_id: String,
    mode: StreamMode,
    message_id: String,
    text: String,
    message_added: bool,
    message_index: Option<usize>,
    next_index: usize,
    tool_calls: BTreeMap<i64, ToolSlot>,
    blocks: BTreeMap<i64, Option<BlockSlot>>,
    output_items: BTreeMap<usize, Value>,
    usage: Value,
    ledger_usage: Option<Value>,
    done_seen: bool,
    finish_reason_seen: bool,
    finish_reason: Option<String>,
    stop_reason: Option<String>,
    saw_message_stop: bool,
    event_name: Option<String>,
    terminal: bool,
}

impl ResponsesStreamTranslator {
    pub fn new(
        model: String,
        response_id: String,
        created_at: i64,
        via_messages: bool,
        request_id: String,
    ) -> Self {
        Self {
            model,
            response_id,
            created_at,
            request_id,
            mode: if via_messages {
                StreamMode::Messages
            } else {
                StreamMode::Chat
            },
            message_id: format!("msg_{}", random_hex(12)),
            text: String::new(),
            message_added: false,
            message_index: None,
            next_index: 0,
            tool_calls: BTreeMap::new(),
            blocks: BTreeMap::new(),
            output_items: BTreeMap::new(),
            usage: Value::Object(Map::new()),
            ledger_usage: None,
            done_seen: false,
            finish_reason_seen: false,
            finish_reason: None,
            stop_reason: None,
            saw_message_stop: false,
            event_name: None,
            terminal: false,
        }
    }

    fn terminal_markers(&self) -> StreamTerminalMarkers {
        match self.mode {
            StreamMode::Chat => StreamTerminalMarkers::Chat {
                finish_reason: self.finish_reason_seen,
                done: self.done_seen,
            },
            StreamMode::Messages => StreamTerminalMarkers::Messages {
                message_stop: self.saw_message_stop,
            },
        }
    }

    fn ledger_usage(&self) -> Option<Value> {
        match self.mode {
            StreamMode::Chat => self.ledger_usage.clone(),
            StreamMode::Messages => {
                let fields = crate::ledger::anthropic_usage_fields(Some(&self.usage), true, true);
                (!fields.is_empty()).then(|| crate::ledger::usage_fields_to_json(&fields))
            }
        }
    }

    /// Feed one SSE line (without its trailing newline).
    pub fn feed_line(&mut self, line: &str) -> Vec<(String, Value)> {
        if self.terminal {
            return Vec::new();
        }
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        match self.mode {
            StreamMode::Chat => self.feed_chat_line(line),
            StreamMode::Messages => self.feed_messages_line(line),
        }
    }

    /// Finish the stream at EOF.
    pub fn finish(&mut self) -> Vec<(String, Value)> {
        if self.terminal {
            return Vec::new();
        }
        match self.mode {
            StreamMode::Chat => self.finish_chat(),
            StreamMode::Messages => self.finish_messages(),
        }
    }

    fn failed(&mut self, code: &str, message: &str, mut detail: Value) -> Vec<(String, Value)> {
        self.terminal = true;
        if let Some(object) = detail.as_object_mut() {
            object
                .entry("reason".to_string())
                .or_insert_with(|| json!(code));
            object
                .entry("request_id".to_string())
                .or_insert_with(|| json!(self.request_id));
        }
        let mut error = GatewayError::new(502, message, code)
            .with_detail(detail)
            .object();
        if let Some(object) = error.as_object_mut() {
            object.insert("request_id".to_string(), json!(self.request_id));
        }
        vec![(
            "response.failed".to_string(),
            json!({
                "type": "response.failed",
                "response": {
                    "id": self.response_id,
                    "object": "response",
                    "created_at": self.created_at,
                    "status": "failed",
                    "model": self.model,
                    "output": [],
                    "error": error,
                },
            }),
        )]
    }

    fn feed_chat_line(&mut self, line: &str) -> Vec<(String, Value)> {
        let Some(value) = line.strip_prefix("data:") else {
            return Vec::new();
        };
        let value = value.trim();
        if value == "[DONE]" {
            self.done_seen = true;
            return self.finish_chat();
        }
        let Ok(chunk) = serde_json::from_str::<Value>(value) else {
            return Vec::new();
        };
        let Some(chunk) = chunk.as_object() else {
            return Vec::new();
        };
        if chunk.get("error").is_some_and(truthy) {
            let reason = explicit_error_reason(&Value::Object(chunk.clone()))
                .unwrap_or_else(|| "upstream reported an explicit stream error".to_string());
            return self.failed(
                "upstream_stream_error",
                "Upstream reported an explicit stream error; the completion is incomplete.",
                json!({"upstream_message": reason}),
            );
        }
        if let Some(usage) = chunk.get("usage") {
            if usage.is_object() {
                self.usage = usage.clone();
            }
            self.ledger_usage =
                crate::ledger::merge_usage_snapshots(self.ledger_usage.as_ref(), usage);
        }
        let mut events = Vec::new();
        if let Some(choices) = chunk.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let Some(choice) = choice.as_object() else {
                    continue;
                };
                if let Some(finish) = choice.get("finish_reason").and_then(Value::as_str) {
                    self.finish_reason_seen |= !finish.is_empty();
                    self.finish_reason = Some(finish.to_string());
                }
                let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
                    continue;
                };
                let piece = responses_text(delta.get("content"));
                if !piece.is_empty() {
                    if !self.message_added {
                        self.message_added = true;
                        self.message_index = Some(self.next_index);
                        self.next_index += 1;
                        events.push((
                            "response.output_item.added".to_string(),
                            json!({
                                "type": "response.output_item.added",
                                "output_index": self.message_index,
                                "item": {
                                    "type": "message",
                                    "id": self.message_id,
                                    "status": "in_progress",
                                    "role": "assistant",
                                    "content": [],
                                },
                            }),
                        ));
                    }
                    self.text.push_str(&piece);
                    events.push((
                        "response.output_text.delta".to_string(),
                        json!({
                            "type": "response.output_text.delta",
                            "item_id": self.message_id,
                            "output_index": self.message_index,
                            "content_index": 0,
                            "delta": piece,
                        }),
                    ));
                }
                let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) else {
                    continue;
                };
                for call in tool_calls {
                    let Some(call) = call.as_object() else {
                        continue;
                    };
                    let index = call
                        .get("index")
                        .and_then(Value::as_i64)
                        .filter(|index| *index >= 0)
                        .unwrap_or(0);
                    let slot = self.tool_calls.entry(index).or_insert_with(|| ToolSlot {
                        id: format!("fc_{}", random_hex(12)),
                        call_id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                        sent: 0,
                        added: false,
                        output_index: None,
                    });
                    if let Some(call_id) = call.get("id").and_then(Value::as_str) {
                        if !call_id.is_empty() {
                            slot.call_id = call_id.to_string();
                        }
                    }
                    let Some(function) = call.get("function").and_then(Value::as_object) else {
                        continue;
                    };
                    if let Some(name) = function
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                    {
                        slot.name = name.to_string();
                    }
                    let Some(arguments) = function.get("arguments").and_then(Value::as_str) else {
                        continue;
                    };
                    if arguments.is_empty() {
                        continue;
                    }
                    slot.arguments.push_str(arguments);
                    if slot.name.is_empty() {
                        continue;
                    }
                    if !slot.added {
                        slot.added = true;
                        slot.output_index = Some(self.next_index);
                        self.next_index += 1;
                        events.push((
                            "response.output_item.added".to_string(),
                            json!({
                                "type": "response.output_item.added",
                                "output_index": slot.output_index,
                                "item": {
                                    "type": "function_call",
                                    "id": slot.id,
                                    "call_id": if slot.call_id.is_empty() {
                                        slot.id.clone()
                                    } else {
                                        slot.call_id.clone()
                                    },
                                    "name": slot.name,
                                    "arguments": "",
                                    "status": "in_progress",
                                },
                            }),
                        ));
                    }
                    let pending = slot.arguments[slot.sent..].to_string();
                    slot.sent = slot.arguments.len();
                    if !pending.is_empty() {
                        events.push((
                            "response.function_call_arguments.delta".to_string(),
                            json!({
                                "type": "response.function_call_arguments.delta",
                                "item_id": slot.id,
                                "output_index": slot.output_index,
                                "delta": pending,
                            }),
                        ));
                    }
                }
            }
        }
        events
    }

    fn finish_chat(&mut self) -> Vec<(String, Value)> {
        let mut events = Vec::new();
        if !self.done_seen {
            events.extend(self.failed(
                "upstream_eof_without_done",
                UPSTREAM_EOF_WITHOUT_DONE,
                json!({}),
            ));
            return events;
        }
        if self.message_added {
            let Some(index) = self.message_index else {
                return events;
            };
            let item = json!({
                "type": "message",
                "id": self.message_id,
                "status": "completed",
                "role": "assistant",
                "content": [{"type": "output_text", "text": self.text,
                              "annotations": []}],
            });
            self.output_items.insert(index, item.clone());
            events.push((
                "response.output_item.done".to_string(),
                json!({
                    "type": "response.output_item.done",
                    "output_index": index,
                    "item": item,
                }),
            ));
        }
        let indices: Vec<i64> = self.tool_calls.keys().copied().collect();
        for index in indices {
            let slot = self.tool_calls.get_mut(&index).expect("tool slot");
            if slot.name.is_empty() {
                continue;
            }
            if !slot.added {
                slot.added = true;
                slot.output_index = Some(self.next_index);
                self.next_index += 1;
                events.push((
                    "response.output_item.added".to_string(),
                    json!({
                        "type": "response.output_item.added",
                        "output_index": slot.output_index,
                        "item": {
                            "type": "function_call",
                            "id": slot.id,
                            "call_id": if slot.call_id.is_empty() {
                                slot.id.clone()
                            } else {
                                slot.call_id.clone()
                            },
                            "name": slot.name,
                            "arguments": "",
                            "status": "in_progress",
                        },
                    }),
                ));
            }
            let item = json!({
                "type": "function_call",
                "id": slot.id,
                "call_id": if slot.call_id.is_empty() {
                    slot.id.clone()
                } else {
                    slot.call_id.clone()
                },
                "name": slot.name,
                "arguments": slot.arguments,
                "status": "completed",
            });
            if let Some(output_index) = slot.output_index {
                self.output_items.insert(output_index, item.clone());
                events.push((
                    "response.output_item.done".to_string(),
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": item,
                    }),
                ));
            }
        }
        let (status, incomplete) = match self.finish_reason.as_deref() {
            Some("length") => ("incomplete", Some(json!({"reason": "max_output_tokens"}))),
            Some("content_filter") => ("incomplete", Some(json!({"reason": "content_filter"}))),
            _ => ("completed", None),
        };
        let ordered: Vec<Value> = self.output_items.values().cloned().collect();
        let name = if incomplete.is_some() {
            "response.incomplete"
        } else {
            "response.completed"
        };
        let mut response = json!({
            "id": self.response_id,
            "object": "response",
            "created_at": self.created_at,
            "status": status,
            "model": self.model,
            "output": ordered,
            "usage": chat_usage(Some(&self.usage)),
        });
        if let Some(incomplete) = incomplete {
            response["incomplete_details"] = incomplete;
        }
        self.terminal = true;
        events.push((
            name.to_string(),
            json!({"type": name, "response": response}),
        ));
        events
    }

    fn feed_messages_line(&mut self, line: &str) -> Vec<(String, Value)> {
        if let Some(name) = line.strip_prefix("event:") {
            self.event_name = Some(name.trim().to_string());
            return Vec::new();
        }
        let Some(value) = line.strip_prefix("data:") else {
            return Vec::new();
        };
        let value = value.trim();
        if value == "[DONE]" {
            return Vec::new();
        }
        let Ok(event) = serde_json::from_str::<Value>(value) else {
            return Vec::new();
        };
        let Some(event) = event.as_object() else {
            return Vec::new();
        };
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .or(self.event_name.as_deref())
            .map(str::to_string);
        self.event_name = None;
        let Some(kind) = kind else {
            return Vec::new();
        };
        match kind.as_str() {
            "message_start" => {
                if let Some(message) = event.get("message").and_then(Value::as_object) {
                    self.merge_messages_usage(message.get("usage"));
                }
                Vec::new()
            }
            "content_block_start" => {
                let Some(index) = event.get("index").and_then(Value::as_i64) else {
                    return Vec::new();
                };
                let Some(block) = event.get("content_block").and_then(Value::as_object) else {
                    return Vec::new();
                };
                let mut events = Vec::new();
                let slot = match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let item = json!({
                            "type": "message",
                            "id": format!("msg_{}", random_hex(12)),
                            "status": "in_progress",
                            "role": "assistant",
                            "content": [],
                        });
                        let output_index = self.next_index;
                        self.next_index += 1;
                        events.push((
                            "response.output_item.added".to_string(),
                            json!({
                                "type": "response.output_item.added",
                                "output_index": output_index,
                                "item": item,
                            }),
                        ));
                        BlockSlot::Text {
                            id: item["id"].as_str().unwrap_or_default().to_string(),
                            output_index,
                            text: String::new(),
                            done: false,
                        }
                    }
                    Some("tool_use") => {
                        let Some(name) = block
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|name| !name.is_empty())
                        else {
                            self.blocks.insert(index, None);
                            return events;
                        };
                        let call_id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("call_{}", random_hex(12)));
                        let id = format!("fc_{}", random_hex(12));
                        let output_index = self.next_index;
                        self.next_index += 1;
                        events.push((
                            "response.output_item.added".to_string(),
                            json!({
                                "type": "response.output_item.added",
                                "output_index": output_index,
                                "item": {
                                    "type": "function_call",
                                    "id": id,
                                    "call_id": call_id,
                                    "name": name,
                                    "arguments": "",
                                    "status": "in_progress",
                                },
                            }),
                        ));
                        BlockSlot::Tool {
                            id,
                            call_id,
                            name: name.to_string(),
                            arguments: String::new(),
                            output_index,
                            done: false,
                        }
                    }
                    _ => {
                        self.blocks.insert(index, None);
                        return events;
                    }
                };
                self.blocks.insert(index, Some(slot));
                let Some(Some(slot)) = self.blocks.get_mut(&index) else {
                    return events;
                };
                match slot {
                    BlockSlot::Text {
                        id,
                        output_index,
                        text,
                        ..
                    } => {
                        if let Some(piece) = block
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|piece| !piece.is_empty())
                        {
                            text.push_str(piece);
                            events.push((
                                "response.output_text.delta".to_string(),
                                json!({
                                    "type": "response.output_text.delta",
                                    "item_id": id,
                                    "output_index": output_index,
                                    "content_index": 0,
                                    "delta": piece,
                                }),
                            ));
                        }
                    }
                    BlockSlot::Tool {
                        id,
                        output_index,
                        arguments,
                        ..
                    } => {
                        if let Some(input) = block.get("input").and_then(Value::as_object) {
                            if !input.is_empty() {
                                let piece = python_json_dumps(&Value::Object(input.clone()));
                                arguments.push_str(&piece);
                                events.push((
                                    "response.function_call_arguments.delta".to_string(),
                                    json!({
                                        "type": "response.function_call_arguments.delta",
                                        "item_id": id,
                                        "output_index": output_index,
                                        "delta": piece,
                                    }),
                                ));
                            }
                        }
                    }
                }
                events
            }
            "content_block_delta" => {
                let Some(index) = event.get("index").and_then(Value::as_i64) else {
                    return Vec::new();
                };
                let Some(Some(slot)) = self.blocks.get_mut(&index) else {
                    return Vec::new();
                };
                let Some(delta) = event.get("delta").and_then(Value::as_object) else {
                    return Vec::new();
                };
                match (delta.get("type").and_then(Value::as_str), slot) {
                    (
                        Some("text_delta"),
                        BlockSlot::Text {
                            id,
                            output_index,
                            text,
                            ..
                        },
                    ) => {
                        let Some(piece) = delta
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|piece| !piece.is_empty())
                        else {
                            return Vec::new();
                        };
                        text.push_str(piece);
                        vec![(
                            "response.output_text.delta".to_string(),
                            json!({
                                "type": "response.output_text.delta",
                                "item_id": id,
                                "output_index": output_index,
                                "content_index": 0,
                                "delta": piece,
                            }),
                        )]
                    }
                    (
                        Some("input_json_delta"),
                        BlockSlot::Tool {
                            id,
                            output_index,
                            arguments,
                            ..
                        },
                    ) => {
                        let Some(piece) = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .filter(|piece| !piece.is_empty())
                        else {
                            return Vec::new();
                        };
                        arguments.push_str(piece);
                        vec![(
                            "response.function_call_arguments.delta".to_string(),
                            json!({
                                "type": "response.function_call_arguments.delta",
                                "item_id": id,
                                "output_index": output_index,
                                "delta": piece,
                            }),
                        )]
                    }
                    _ => Vec::new(),
                }
            }
            "content_block_stop" => {
                let Some(index) = event.get("index").and_then(Value::as_i64) else {
                    return Vec::new();
                };
                self.done_event(index).into_iter().collect()
            }
            "message_delta" => {
                if let Some(stop_reason) = event
                    .get("delta")
                    .and_then(|delta| delta.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.stop_reason = Some(stop_reason.to_string());
                }
                self.merge_messages_usage(event.get("usage"));
                Vec::new()
            }
            "message_stop" => {
                self.saw_message_stop = true;
                self.finish_messages()
            }
            "error" => {
                let reason = explicit_error_reason(&Value::Object(event.clone()))
                    .unwrap_or_else(|| "upstream reported an explicit stream error".to_string());
                self.failed(
                    "upstream_stream_error",
                    "Upstream reported an explicit stream error; the completion is incomplete.",
                    json!({"upstream_message": reason}),
                )
            }
            _ => Vec::new(),
        }
    }

    fn merge_messages_usage(&mut self, update: Option<&Value>) {
        let Some(update) = update.and_then(Value::as_object) else {
            return;
        };
        let Some(usage) = self.usage.as_object_mut() else {
            return;
        };
        for (key, value) in update {
            if let Value::Object(value) = value {
                let mut current = usage
                    .get(key)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (nested_key, nested_value) in value {
                    current.insert(nested_key.clone(), nested_value.clone());
                }
                usage.insert(key.clone(), Value::Object(current));
            } else {
                usage.insert(key.clone(), value.clone());
            }
        }
    }

    fn done_event(&mut self, index: i64) -> Option<(String, Value)> {
        let slot = self.blocks.get_mut(&index)?.as_mut()?;
        match slot {
            BlockSlot::Text {
                id,
                output_index,
                text,
                done,
            } => {
                if *done {
                    return None;
                }
                *done = true;
                let item = json!({
                    "type": "message",
                    "id": id,
                    "status": "completed",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": text,
                                  "annotations": []}],
                });
                self.output_items.insert(*output_index, item.clone());
                Some((
                    "response.output_item.done".to_string(),
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": item,
                    }),
                ))
            }
            BlockSlot::Tool {
                id,
                call_id,
                name,
                arguments,
                output_index,
                done,
            } => {
                if *done {
                    return None;
                }
                *done = true;
                let item = json!({
                    "type": "function_call",
                    "id": id,
                    "call_id": call_id,
                    "name": name,
                    "arguments": if arguments.is_empty() { "{}" } else { arguments },
                    "status": "completed",
                });
                self.output_items.insert(*output_index, item.clone());
                Some((
                    "response.output_item.done".to_string(),
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": item,
                    }),
                ))
            }
        }
    }

    fn finish_messages(&mut self) -> Vec<(String, Value)> {
        if !self.saw_message_stop {
            return self.failed(
                "upstream_eof_without_message_stop",
                UPSTREAM_EOF_WITHOUT_MESSAGE_STOP,
                json!({}),
            );
        }
        let mut events = Vec::new();
        let indices: Vec<i64> = self.blocks.keys().copied().collect();
        for index in indices {
            if let Some(event) = self.done_event(index) {
                events.push(event);
            }
        }
        let (status, incomplete) = match self.stop_reason.as_deref() {
            Some("max_tokens") => ("incomplete", Some(json!({"reason": "max_output_tokens"}))),
            Some("refusal" | "sensitive") => {
                ("incomplete", Some(json!({"reason": "content_filter"})))
            }
            _ => ("completed", None),
        };
        let ordered: Vec<Value> = self.output_items.values().cloned().collect();
        let name = if incomplete.is_some() {
            "response.incomplete"
        } else {
            "response.completed"
        };
        let mut response = json!({
            "id": self.response_id,
            "object": "response",
            "created_at": self.created_at,
            "status": status,
            "model": self.model,
            "output": ordered,
            "usage": messages_usage(Some(&self.usage)),
        });
        if let Some(incomplete) = incomplete {
            response["incomplete_details"] = incomplete;
        }
        self.terminal = true;
        events.push((
            name.to_string(),
            json!({"type": name, "response": response}),
        ));
        events
    }
}

/// Python `json.dumps(value)` for one SSE tool-input object: default
/// separators and insertion order, so the emitted piece matches Python.
fn python_json_dumps(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let items = map
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}: {}",
                        serde_json::to_string(key).unwrap_or_default(),
                        python_json_dumps(value)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{items}}}")
        }
        Value::Array(items) => {
            let items = items
                .iter()
                .map(python_json_dumps)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{items}]")
        }
        value => serde_json::to_string(value).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::stream_test_support::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::{mpsc, Arc};
    use std::thread;

    fn test_context<'a, 'dispatch>(
        state: &'a AppState,
        dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    ) -> ResponsesContext<'a, 'dispatch> {
        ResponsesContext {
            state,
            dispatch,
            model: "responses-model",
            started_at: Instant::now(),
            deadline: Instant::now() + Duration::from_secs(5),
            client_stream: true,
            input_estimate: 0,
            key_id: None,
            request_id: None,
            http_request_id: "request-id",
            attribution: "absent",
            origin: None,
        }
    }

    fn completed_payload() -> Value {
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_1",
                "status": "completed",
                "output": [],
                "usage": {}
            }
        })
    }

    fn failed_payload() -> Value {
        json!({
            "type": "response.failed",
            "response": {
                "id": "resp_1",
                "status": "failed",
                "output": [],
                "error": {
                    "code": "upstream_stream_error",
                    "message": "upstream boom",
                    "detail": {"reason": "upstream_stream_error"}
                }
            }
        })
    }

    fn streaming_test_state(upstream_base_url: &str, ledger: &std::path::Path) -> Arc<AppState> {
        let mut config = crate::config::GatewayConfig::default();
        config.upstream_base_url = upstream_base_url.to_string();
        config.usage_log = Some(ledger.to_path_buf());
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 1;
        let proxy = Arc::new(crate::readonly::ProxyState::new(&config).expect("proxy state"));
        Arc::new(AppState {
            config: config.clone(),
            ledger: Arc::clone(&proxy.ledger),
            event_log: Arc::clone(&proxy.event_log),
            proxy,
            gate: None,
            control_token: None,
            local_api_key: config.local_api_key.clone(),
            require_local_api_key: false,
            reauth: Arc::new(crate::reauth::ReauthenticationService::new(
                Arc::new(crate::reauth::MissingLoginProvider),
                crate::reauth::ReauthLimits::from_config(&config),
            )),
            login: None,
            watch: Arc::new(crate::watch::WatchStatus::new()),
            shutdown_request: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            capture: None,
            desktop_drain: None,
        })
    }

    fn spawn_failure_upstream(
        first: Vec<u8>,
        failure: Vec<u8>,
    ) -> (String, mpsc::Sender<()>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("upstream listener");
        let addr = listener.local_addr().expect("upstream address");
        let (release_tx, release_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut upstream, peer) = listener.accept().expect("upstream accept");
            upstream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("upstream read timeout");
            let request = crate::http::read_request(&mut upstream, peer.ip())
                .expect("read the full request")
                .expect("gateway closed before the request");
            assert_eq!(request.method, "POST");
            upstream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                      Connection: close\r\n\r\n",
                )
                .expect("write response head");
            upstream.write_all(&first).expect("write observed usage");
            upstream.flush().expect("flush observed usage");
            release_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("release upstream failure");
            upstream.write_all(&failure).expect("write upstream error");
            upstream.flush().expect("flush upstream error");
        });
        (format!("http://{addr}"), release_tx, handle)
    }

    #[test]
    fn failed_response_delivery_settles_observed_upstream_usage() {
        for (via_messages, cached) in [(false, false), (true, false), (true, true)] {
            let tmp = um_test_harness::TempDataDir::new("um-responses-delivery-").unwrap();
            let ledger = tmp.path().join("usage.jsonl");
            let first = if via_messages {
                let mut usage = json!({"input_tokens": 7, "output_tokens": 0});
                if cached {
                    usage["cache_read_input_tokens"] = json!(1000);
                    usage["cache_creation_input_tokens"] = json!(20);
                }
                let start = json!({"type": "message_start", "message": {
                    "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
                    "content": [], "stop_reason": null, "stop_sequence": null, "usage": usage
                }});
                let mut first = format!("event: message_start\ndata: {start}\n\n").into_bytes();
                first.extend_from_slice(
                    b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                );
                first.extend_from_slice(
                    b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
                );
                first.extend_from_slice(
                    b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
                );
                first
            } else {
                b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n"
                    .to_vec()
            };
            let failure = if via_messages {
                b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded\",\"message\":\"boom\"}}\n\n"
                    .to_vec()
            } else {
                b"data: {\"error\":{\"message\":\"boom\"}}\n\n".to_vec()
            };
            let (upstream, release, upstream_handle) = spawn_failure_upstream(first, failure);
            let state = streaming_test_state(&upstream, &ledger);
            let (mut stream, mut peer) = loopback_pair();
            let gateway_writer = stream.try_clone().expect("clone gateway stream");
            let (done_tx, done_rx) = mpsc::channel();
            let controller = thread::spawn(move || {
                peer.set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("client read timeout");
                let mut raw = Vec::new();
                let mut buffer = [0u8; 256];
                while !raw
                    .windows(b"response.output_text.delta".len())
                    .any(|window| window == b"response.output_text.delta")
                {
                    let read = peer.read(&mut buffer).expect("read gateway stream");
                    assert_ne!(read, 0, "gateway closed before observed delta");
                    raw.extend_from_slice(&buffer[..read]);
                }
                gateway_writer
                    .shutdown(Shutdown::Write)
                    .expect("force failure frame write error");
                release.send(()).expect("release upstream failure");
                done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("wait for gateway settlement");
                let mut rest = Vec::new();
                peer.read_to_end(&mut rest).expect("read through EOF");
                raw.extend_from_slice(&rest);
                assert!(
                    !raw.windows(b"response.failed".len())
                        .any(|window| window == b"response.failed"),
                    "the failed response frame must not be delivered"
                );
            });
            let request = test_request("/v1/responses");
            let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
            let context = test_context(&state, &dispatch);
            let result = forward_stream_with(
                &context,
                &mut stream,
                Map::new(),
                if via_messages {
                    "/api/v1/messages"
                } else {
                    "/api/chat/completions"
                },
                if via_messages {
                    vec![("Anthropic-Version".to_string(), "2023-06-01".to_string())]
                } else {
                    Vec::new()
                },
                via_messages,
            );
            assert!(matches!(
                result,
                ChatResult::Written {
                    close: true,
                    failed: true
                }
            ));
            assert!(dispatch.delivery_failed());
            done_tx.send(()).expect("release client");
            controller.join().expect("client controller");
            upstream_handle.join().expect("upstream");
            let rows: Vec<Value> = std::fs::read_to_string(&ledger)
                .expect("read usage ledger")
                .lines()
                .map(|line| serde_json::from_str(line).expect("valid ledger event"))
                .collect();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["status"], json!("upstream_stream_error"));
            assert_eq!(rows[0]["usage_source"], json!("upstream"));
            assert_eq!(rows[0]["estimated"], json!(false));
            let (input_tokens, output_tokens, cached_input_tokens, cache_report_status) =
                if via_messages {
                    if cached {
                        (1027, 2, 1000, "reported")
                    } else {
                        (7, 2, 0, "unreported")
                    }
                } else {
                    (11, 7, 0, "unreported")
                };
            assert_eq!(rows[0]["input_tokens"], json!(input_tokens));
            assert_eq!(rows[0]["output_tokens"], json!(output_tokens));
            assert_eq!(rows[0]["cached_input_tokens"], json!(cached_input_tokens));
            assert_eq!(rows[0]["cache_report_status"], json!(cache_report_status));
        }
    }

    #[test]
    fn response_completed_is_not_written_after_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut responses = ResponsesStreamState::new(Vec::new());
        responses.committed = true;

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.completed",
            &completed_payload(),
        );
        assert!(!handled);
        assert_eq!(responses.status, "client_disconnected");
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn response_completed_before_commit_is_not_committed_after_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut responses = ResponsesStreamState::new(Vec::new());

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.completed",
            &completed_payload(),
        );
        assert!(!handled);
        assert!(!responses.committed);
        assert_eq!(responses.status, "client_disconnected");
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn aggregate_failure_is_not_sent_after_unread_half_close() {
        for closed in [false, true] {
            let state = test_state();
            let (stream, peer) = loopback_pair();
            let request = test_request("/v1/responses");
            let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
            let context = test_context(&state, &dispatch);
            if closed {
                half_close_with_unread_bytes(&stream, &peer);
            }
            let response = aggregate_failure_response("upstream_explicit_error", None);
            let result = finish_aggregate(
                &context,
                &stream,
                &AttemptStats::default(),
                ChatResult::Response(response),
            );
            if closed {
                assert!(matches!(result, ChatResult::ClientDisconnected));
            } else {
                assert_eq!(result.final_failure_status().as_deref(), Some("HTTP502"));
            }
        }
    }

    #[test]
    fn response_failed_is_not_written_after_unread_half_close() {
        check_responses_error_delivery(true);
    }

    #[test]
    fn responses_write_error_keeps_the_observed_upstream_failure() {
        check_responses_error_delivery(false);
    }

    fn check_responses_error_delivery(half_closed: bool) {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        if half_closed {
            half_close_with_unread_bytes(&stream, &peer);
        } else {
            stream
                .shutdown(Shutdown::Write)
                .expect("force message write failure");
        }
        let mut responses = ResponsesStreamState::new(Vec::new());
        responses.committed = true;

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.failed",
            &failed_payload(),
        );
        assert!(handled);
        assert_eq!(responses.status, "upstream_stream_error");
        assert!(responses.terminal);
        assert!(!responses.failure_written);
        if half_closed {
            assert_no_peer_bytes(&mut peer);
        } else {
            peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            assert_eq!(std::io::Read::read(&mut peer, &mut [0]).unwrap(), 0);
        }
        assert!(
            dispatch.delivery_failed(),
            "an unsent upstream error cannot complete a trial"
        );
    }

    #[test]
    fn response_output_delta_is_not_written_after_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut responses = ResponsesStreamState::new(Vec::new());
        responses.committed = true;
        let payload = json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "late"
        });

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.output_text.delta",
            &payload,
        );
        assert!(!handled);
        assert_eq!(responses.status, "client_disconnected");
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn delivered_response_completed_stays_ok_when_client_closes_after_receiving_it() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        let mut responses = ResponsesStreamState::new(Vec::new());
        responses.committed = true;

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.completed",
            &completed_payload(),
        );
        assert!(handled);
        assert_eq!(responses.status, "ok");
        let raw = read_peer_available(&mut peer);
        assert!(
            raw.windows(b"event: response.completed".len())
                .any(|window| window == b"event: response.completed"),
            "the connected client must receive the successful terminal frame"
        );
        let mut peer = peer.try_clone().expect("clone peer");
        peer.write_all(b"unread").expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("close client");
        assert_eq!(responses.status, "ok");
    }

    #[test]
    fn delivered_response_failed_stays_upstream_error_when_client_closes_after_receiving_it() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/responses");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        let mut responses = ResponsesStreamState::new(Vec::new());
        responses.committed = true;

        let handled = handle_responses_stream_event(
            &mut stream,
            &context,
            &mut responses,
            "response.failed",
            &failed_payload(),
        );
        assert!(handled);
        assert_eq!(responses.status, "upstream_stream_error");
        assert!(responses.failure_written);
        let raw = read_peer_available(&mut peer);
        assert!(
            raw.windows(b"event: response.failed".len())
                .any(|window| window == b"event: response.failed"),
            "the connected client must receive the failure frame"
        );
        let mut peer = peer.try_clone().expect("clone peer");
        peer.write_all(b"unread").expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("close client");
        assert!(!dispatch.delivery_failed());
        assert_eq!(
            responses.status, "upstream_stream_error",
            "closing after delivery must not overwrite the upstream failure outcome"
        );
    }
}
