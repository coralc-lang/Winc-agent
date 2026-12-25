use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{json, Value};

use crate::config::{Protocol, ProviderDef};
use crate::protocol::read_all_limited;
use crate::state::{CancelToken, History, ToolCall, Usage};

pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

pub struct ChatResponse {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub gemini_parts: Option<Vec<Value>>,
    pub usage: Usage,
}

fn usage_from_fields(
    value: &Value,
    input_keys: &[&str],
    output_keys: &[&str],
    total_keys: &[&str],
) -> Usage {
    let pick = |keys: &[&str]| -> u64 {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(Value::as_u64))
            .unwrap_or(0)
    };
    let mut usage = Usage {
        input_tokens: pick(input_keys),
        output_tokens: pick(output_keys),
        total_tokens: pick(total_keys),
    };
    if usage.total_tokens == 0 {
        usage.total_tokens = usage.input_tokens + usage.output_tokens;
    }
    usage
}

fn escape_config(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn option(config: &mut String, name: &str, value: &str) {
    config.push_str(name);
    config.push_str(" = \"");
    config.push_str(&escape_config(value));
    config.push_str("\"\n");
}

fn request_config(url: &str, headers: &[(String, String)], body: Option<&str>) -> String {
    let mut config = String::new();
    option(&mut config, "url", url);
    for (name, value) in headers {
        option(&mut config, "header", &format!("{name}: {value}"));
    }
    if let Some(body) = body {
        option(&mut config, "data-binary", body);
    }
    config
}

fn curl_run(
    config: String,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&str),
) -> Result<(u16, String), String> {
    if cancel.is_cancelled() {
        return Err("cancelled".to_string());
    }
    let mut command = Command::new("curl");
    command
        .args([
            "--silent",
            "--show-error",
            "--no-buffer",
            "--location",
            "--max-time",
            "600",
            "--proto",
            "=http,https",
            "--config",
            "-",
            "--write-out",
            "\n__WINC_AGENT_STATUS__%{http_code}\n",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start curl: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("cannot open curl stdin")?;
    let stdout = child.stdout.take().ok_or("cannot open curl stdout")?;
    let stderr = child.stderr.take().ok_or("cannot open curl stderr")?;
    let config_bytes = config.into_bytes();
    thread::spawn(move || {
        let _ = stdin.write_all(&config_bytes);
    });
    let stderr_handle = thread::spawn(move || read_all_limited(stderr, 8192));
    cancel.set_child(child);

    let mut status: Option<u16> = None;
    let mut raw = String::new();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let clean = line.trim_end_matches(['\r', '\n']);
        if let Some(code) = clean.strip_prefix("__WINC_AGENT_STATUS__") {
            status = code.trim().parse::<u16>().ok();
            continue;
        }
        if raw.len() < 4 * 1024 * 1024 {
            raw.push_str(clean);
            raw.push('\n');
        }
        on_line(clean);
    }
    if let Some(mut child) = cancel.take_child() {
        let _ = child.wait();
    }
    let stderr = stderr_handle.join().unwrap_or_default();
    if cancel.is_cancelled() {
        return Err("cancelled".to_string());
    }
    let status = status.unwrap_or(0);
    if status == 0 {
        let message = stderr.trim();
        return Err(if message.is_empty() {
            "curl failed without an HTTP status".to_string()
        } else {
            format!("curl failed: {message}")
        });
    }
    if !(200..300).contains(&status) {
        let message = parse_error(&raw).unwrap_or_else(|| {
            let text = raw.trim();
            if text.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {}", clip_text(text, 600))
            }
        });
        return Err(message);
    }
    Ok((status, raw))
}

fn clip_text(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

fn parse_error(raw: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let message = value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| value.get("message").and_then(Value::as_str))
        .or_else(|| value.get("detail").and_then(Value::as_str))?;
    let message = message.trim();
    if message.is_empty() {
        None
    } else {
        Some(clip_text(message, 600))
    }
}

fn auth_headers(def: &ProviderDef, key: &str, accept_sse: bool) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    headers.push((
        "Accept".to_string(),
        if accept_sse {
            "text/event-stream".to_string()
        } else {
            "application/json".to_string()
        },
    ));
    let key = key.trim();
    match def.protocol {
        Protocol::OpenAi => {
            if !key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
        }
        Protocol::Anthropic => {
            if !key.is_empty() {
                headers.push(("x-api-key".to_string(), key.to_string()));
            }
            headers.push(("anthropic-version".to_string(), "2026-10-21".to_string()));
        }
        Protocol::Gemini => {
            if !key.is_empty() {
                headers.push(("x-goog-api-key".to_string(), key.to_string()));
            }
        }
    }
    headers
}

fn get_json(url: &str, headers: &[(String, String)]) -> Result<Value, String> {
    let config = request_config(url, headers, None);
    let (_status, raw) = curl_run(config, &CancelToken::new(), |_| {})?;
    serde_json::from_str(raw.trim()).map_err(|e| format!("invalid JSON response: {e}"))
}

pub fn fallback_models(def: &ProviderDef) -> Vec<String> {
    if matches!(def.id.as_str(), "zai" | "zaicoding") {
        return vec![
            "glm-5.4".to_string(),
            "glm-5.3".to_string(),
            "glm-5.3-flash".to_string(),
            "glm-5.2".to_string(),
            "glm-5-turbo".to_string(),
            "glm-4.6".to_string(),
            "glm-4.5".to_string(),
            "glm-4.5-air".to_string(),
        ];
    }
    Vec::new()
}

pub fn fetch_models(
    def: &ProviderDef,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Base URL is empty".to_string());
    }
    let headers = auth_headers(def, api_key, false);
    let url = match def.protocol {
        Protocol::OpenAi => format!("{base}/models"),
        Protocol::Anthropic => format!("{base}/models?limit=1000"),
        Protocol::Gemini => format!("{base}/models?pageSize=1000"),
    };
    let value = get_json(&url, &headers)?;
    let mut models = BTreeSet::new();
    match def.protocol {
        Protocol::OpenAi => {
            let items = value
                .get("data")
                .and_then(Value::as_array)
                .or_else(|| value.as_array());
            if let Some(items) = items {
                for item in items {
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("name").and_then(Value::as_str))
                        .or_else(|| item.as_str());
                    if let Some(id) = id {
                        let id = id.trim();
                        if !id.is_empty() {
                            models.insert(id.to_string());
                        }
                    }
                }
            }
        }
        Protocol::Anthropic => {
            if let Some(items) = value.get("data").and_then(Value::as_array) {
                for item in items {
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("display_name").and_then(Value::as_str));
                    if let Some(id) = id {
                        let id = id.trim();
                        if !id.is_empty() {
                            models.insert(id.to_string());
                        }
                    }
                }
            }
        }
        Protocol::Gemini => {
            if let Some(items) = value.get("models").and_then(Value::as_array) {
                for item in items {
                    let supported = item
                        .get("supportedGenerationMethods")
                        .or_else(|| item.get("supported_generation_methods"))
                        .and_then(Value::as_array);
                    if let Some(methods) = supported {
                        let ok = methods
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|m| m == "generateContent");
                        if !ok {
                            continue;
                        }
                    }
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        let id = name.trim().strip_prefix("models/").unwrap_or(name.trim());
                        if !id.is_empty() {
                            models.insert(id.to_string());
                        }
                    }
                }
            }
        }
    }
    if models.is_empty() {
        return Err("No models were returned by the provider".to_string());
    }
    let mut list: Vec<String> = models.into_iter().collect();
    list.sort_unstable_by_key(|m| m.to_lowercase());
    list.truncate(300);
    Ok(list)
}

fn extract_message_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn extract_error(value: &Value) -> String {
    value
        .get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        })
        .or_else(|| value.get("message").and_then(Value::as_str))
        .unwrap_or("provider returned an error")
        .to_string()
}

pub fn chat_completion(
    def: &ProviderDef,
    base_url: &str,
    api_key: &str,
    model: &str,
    system: &str,
    history: &[History],
    tools: &[ToolSpec],
    thinking: &str,
    cancel: &CancelToken,
    on_text: &mut dyn FnMut(&str),
) -> Result<ChatResponse, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Base URL is empty".to_string());
    }
    match def.protocol {
        Protocol::OpenAi => chat_openai(
            def, base, api_key, model, system, history, tools, thinking, cancel, on_text,
        ),
        Protocol::Anthropic => chat_anthropic(
            def, base, api_key, model, system, history, tools, thinking, cancel, on_text,
        ),
        Protocol::Gemini => chat_gemini(
            def, base, api_key, model, system, history, tools, thinking, cancel, on_text,
        ),
    }
}

fn openai_messages(system: &str, history: &[History]) -> Vec<Value> {
    let mut messages = vec![json!({ "role": "system", "content": system })];
    for item in history {
        match item {
            History::User { content } => {
                messages.push(json!({ "role": "user", "content": content }));
            }
            History::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if tool_calls.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                } else {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments,
                                }
                            })
                        })
                        .collect();
                    let content_value = if content.is_empty() {
                        Value::Null
                    } else {
                        Value::String(content.clone())
                    };
                    messages.push(json!({
                        "role": "assistant",
                        "content": content_value,
                        "tool_calls": calls,
                    }));
                }
            }
            History::Tool { id, content, .. } => {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": content,
                }));
            }
        }
    }
    messages
}

fn openai_finish(
    content: String,
    reasoning: String,
    parts: BTreeMap<u64, (String, String, String)>,
) -> ChatResponse {
    let mut tool_calls = Vec::new();
    for (index, (id, name, arguments)) in parts {
        if name.trim().is_empty() {
            continue;
        }
        let id = if id.trim().is_empty() {
            format!("call_{index}")
        } else {
            id
        };
        let arguments = if arguments.trim().is_empty() {
            "{}".to_string()
        } else {
            arguments
        };
        tool_calls.push(ToolCall {
            id,
            name,
            arguments,
        });
    }
    ChatResponse {
        content,
        reasoning,
        tool_calls,
        gemini_parts: None,
        usage: Usage::default(),
    }
}

fn chat_openai(
    def: &ProviderDef,
    base: &str,
    api_key: &str,
    model: &str,
    system: &str,
    history: &[History],
    tools: &[ToolSpec],
    thinking: &str,
    cancel: &CancelToken,
    on_text: &mut dyn FnMut(&str),
) -> Result<ChatResponse, String> {
    let messages = openai_messages(system, history);
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    let effort = thinking.trim();
    if !effort.is_empty() && !matches!(effort, "default" | "off") {
        body["reasoning_effort"] = json!(effort);
    }
    if !tools.is_empty() {
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.schema,
                    }
                })
            })
            .collect();
        body["tools"] = Value::Array(tool_defs);
    }
    let url = format!("{base}/chat/completions");
    let headers = auth_headers(def, api_key, true);
    let config = request_config(&url, &headers, Some(&body.to_string()));

    let mut content = String::new();
    let mut reasoning = String::new();
    let mut parts: BTreeMap<u64, (String, String, String)> = BTreeMap::new();
    let mut saw_delta = false;
    let mut done = false;
    let mut stream_error: Option<String> = None;
    let mut usage = Usage::default();

    let (_status, raw) = curl_run(config, cancel, |line| {
        if done {
            return;
        }
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = data.trim();
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            done = true;
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if value.get("error").is_some() {
            stream_error = Some(extract_error(&value));
            done = true;
            return;
        }
        if let Some(found) = value.get("usage") {
            usage = usage_from_fields(
                found,
                &["prompt_tokens", "input_tokens"],
                &["completion_tokens", "output_tokens"],
                &["total_tokens"],
            );
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return;
        };
        if choices.is_empty() {
            return;
        }
        saw_delta = true;
        for choice in choices {
            let delta = choice
                .get("delta")
                .or_else(|| choice.get("message"))
                .unwrap_or(&Value::Null);
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    content.push_str(text);
                    on_text(&content);
                }
            }
            for key in ["reasoning", "reasoning_content", "thinking"] {
                if let Some(text) = delta.get(key).and_then(Value::as_str) {
                    if !text.is_empty() {
                        reasoning.push_str(text);
                    }
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let entry = parts.entry(index).or_default();
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(function) = call.get("function") {
                        if let Some(name) = function.get("name").and_then(Value::as_str) {
                            if !name.is_empty() {
                                entry.1 = name.to_string();
                            }
                        }
                        if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                            entry.2.push_str(arguments);
                        }
                    }
                }
            }
        }
    })?;

    if let Some(error) = stream_error {
        return Err(error);
    }
    if !saw_delta && content.is_empty() && parts.is_empty() {
        let value: Value =
            serde_json::from_str(raw.trim()).map_err(|e| format!("invalid JSON response: {e}"))?;
        if value.get("error").is_some() {
            return Err(extract_error(&value));
        }
        if let Some(message) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
        {
            content = extract_message_text(message.get("content"));
            for key in ["reasoning", "reasoning_content", "thinking"] {
                if let Some(text) = message.get(key).and_then(Value::as_str) {
                    reasoning.push_str(text);
                }
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for (index, call) in calls.iter().enumerate() {
                    let index = call
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(index as u64);
                    let entry = parts.entry(index).or_default();
                    entry.0 = call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(function) = call.get("function") {
                        entry.1 = function
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        entry.2 = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                    }
                }
            }
            if let Some(found) = value.get("usage") {
                usage = usage_from_fields(
                    found,
                    &["prompt_tokens", "input_tokens"],
                    &["completion_tokens", "output_tokens"],
                    &["total_tokens"],
                );
            }
            if !content.is_empty() {
                on_text(&content);
            }
        } else {
            return Err("Unexpected provider response".to_string());
        }
    }
    let mut response = openai_finish(content, reasoning, parts);
    response.usage = usage;
    if response.content.trim().is_empty() && response.tool_calls.is_empty() {
        return Err("The model returned an empty response".to_string());
    }
    Ok(response)
}

fn anthropic_messages(history: &[History]) -> Vec<Value> {
    let mut grouped: Vec<(String, Vec<Value>)> = Vec::new();
    let mut push = |role: &str, block: Value| {
        if let Some((last_role, blocks)) = grouped.last_mut() {
            if last_role == role {
                blocks.push(block);
                return;
            }
        }
        grouped.push((role.to_string(), vec![block]));
    };
    for item in history {
        match item {
            History::User { content } => {
                push("user", json!({ "type": "text", "text": content }));
            }
            History::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.trim().is_empty() {
                    push("assistant", json!({ "type": "text", "text": content }));
                }
                for call in tool_calls {
                    let input: Value =
                        serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                    push(
                        "assistant",
                        json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": input,
                        }),
                    );
                }
            }
            History::Tool { id, content, .. } => {
                push(
                    "user",
                    json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": content,
                    }),
                );
            }
        }
    }
    grouped
        .into_iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect()
}

fn anthropic_parse_payload(value: &Value) -> Option<ChatResponse> {
    let content_items = value.get("content").and_then(Value::as_array)?;
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    for (index, item) in content_items.iter().enumerate() {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    content.push_str(text);
                }
            }
            Some("tool_use") => {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("toolu_{index}"));
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let input = item.get("input").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments: input.to_string(),
                });
            }
            _ => {}
        }
    }
    if content.trim().is_empty() && tool_calls.is_empty() {
        return None;
    }
    Some(ChatResponse {
        content,
        reasoning: String::new(),
        tool_calls,
        gemini_parts: None,
        usage: Usage::default(),
    })
}

fn chat_anthropic(
    def: &ProviderDef,
    base: &str,
    api_key: &str,
    model: &str,
    system: &str,
    history: &[History],
    tools: &[ToolSpec],
    thinking: &str,
    cancel: &CancelToken,
    on_text: &mut dyn FnMut(&str),
) -> Result<ChatResponse, String> {
    let messages = anthropic_messages(history);
    let mut body = json!({
        "model": model,
        "max_tokens": 8192,
        "system": system,
        "messages": messages,
        "stream": true,
    });
    let effort = thinking.trim();
    if !effort.is_empty() && !matches!(effort, "default" | "off") {
        body["output_config"] = json!({ "effort": effort });
    }
    if !tools.is_empty() {
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.schema,
                })
            })
            .collect();
        body["tools"] = Value::Array(tool_defs);
    }
    let url = format!("{base}/messages");
    let headers = auth_headers(def, api_key, true);
    let config = request_config(&url, &headers, Some(&body.to_string()));

    struct Block {
        kind: String,
        text: String,
        id: String,
        name: String,
        json: String,
    }

    let mut blocks: BTreeMap<u64, Block> = BTreeMap::new();
    let mut saw_event = false;
    let mut done = false;
    let mut stream_error: Option<String> = None;
    let mut usage = Usage::default();

    let (_status, raw) = curl_run(config, cancel, |line| {
        if done {
            return;
        }
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = data.trim();
        if payload.is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        saw_event = true;
        match value.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(found) = value.get("message").and_then(|m| m.get("usage")) {
                    let u = usage_from_fields(found, &["input_tokens"], &["output_tokens"], &[]);
                    usage.input_tokens = u.input_tokens;
                    usage.output_tokens = usage.output_tokens.max(u.output_tokens);
                    usage.total_tokens = usage.input_tokens + usage.output_tokens;
                }
            }
            Some("message_delta") => {
                if let Some(found) = value.get("usage") {
                    let u = usage_from_fields(found, &["input_tokens"], &["output_tokens"], &[]);
                    if u.input_tokens > 0 {
                        usage.input_tokens = u.input_tokens;
                    }
                    if u.output_tokens > 0 {
                        usage.output_tokens = usage.output_tokens.max(u.output_tokens);
                    }
                    usage.total_tokens = usage.input_tokens + usage.output_tokens;
                }
            }
            Some("content_block_start") => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(block) = value.get("content_block") {
                    let kind = block
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let json = match block.get("input") {
                        Some(Value::Object(map)) if !map.is_empty() => {
                            serde_json::to_string(&Value::Object(map.clone())).unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    blocks.insert(
                        index,
                        Block {
                            kind,
                            text,
                            id,
                            name,
                            json,
                        },
                    );
                }
            }
            Some("content_block_delta") => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(delta) = value.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                let entry = blocks.entry(index).or_insert_with(|| Block {
                                    kind: "text".to_string(),
                                    text: String::new(),
                                    id: String::new(),
                                    name: String::new(),
                                    json: String::new(),
                                });
                                entry.text.push_str(text);
                                let content: String = blocks
                                    .values()
                                    .filter(|b| b.kind == "text")
                                    .map(|b| b.text.as_str())
                                    .collect();
                                on_text(&content);
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            {
                                let entry = blocks.entry(index).or_insert_with(|| Block {
                                    kind: "tool_use".to_string(),
                                    text: String::new(),
                                    id: String::new(),
                                    name: String::new(),
                                    json: String::new(),
                                });
                                entry.json.push_str(partial);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("error") => {
                stream_error = Some(extract_error(&value));
                done = true;
            }
            Some("message_stop") => {
                done = true;
            }
            _ => {}
        }
    })?;

    if let Some(error) = stream_error {
        return Err(error);
    }
    if !saw_event {
        let value: Value =
            serde_json::from_str(raw.trim()).map_err(|e| format!("invalid JSON response: {e}"))?;
        if value.get("error").is_some() {
            return Err(extract_error(&value));
        }
        if let Some(mut response) = anthropic_parse_payload(&value) {
            if let Some(found) = value.get("usage") {
                response.usage =
                    usage_from_fields(found, &["input_tokens"], &["output_tokens"], &[]);
            }
            if !response.content.is_empty() {
                on_text(&response.content);
            }
            return Ok(response);
        }
        return Err("Unexpected provider response".to_string());
    }
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    for (index, block) in blocks {
        match block.kind.as_str() {
            "text" => content.push_str(&block.text),
            "tool_use" => {
                if block.name.trim().is_empty() {
                    continue;
                }
                let id = if block.id.trim().is_empty() {
                    format!("toolu_{index}")
                } else {
                    block.id
                };
                let arguments = if block.json.trim().is_empty() {
                    "{}".to_string()
                } else {
                    block.json
                };
                tool_calls.push(ToolCall {
                    id,
                    name: block.name,
                    arguments,
                });
            }
            _ => {}
        }
    }
    if content.trim().is_empty() && tool_calls.is_empty() {
        return Err("The model returned an empty response".to_string());
    }
    Ok(ChatResponse {
        content,
        reasoning: String::new(),
        tool_calls,
        gemini_parts: None,
        usage,
    })
}

fn gemini_contents(history: &[History]) -> Vec<Value> {
    let mut grouped: Vec<(String, Vec<Value>)> = Vec::new();
    let mut push = |role: &str, part: Value| {
        if let Some((last_role, parts)) = grouped.last_mut() {
            if last_role == role {
                parts.push(part);
                return;
            }
        }
        grouped.push((role.to_string(), vec![part]));
    };
    for item in history {
        match item {
            History::User { content } => {
                push("user", json!({ "text": content }));
            }
            History::Assistant {
                content,
                tool_calls,
                gemini_parts,
                ..
            } => {
                if let Some(parts) = gemini_parts {
                    for part in parts {
                        push("model", part.clone());
                    }
                } else {
                    if !content.trim().is_empty() {
                        push("model", json!({ "text": content }));
                    }
                    for call in tool_calls {
                        let args: Value =
                            serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                        push(
                            "model",
                            json!({
                                "functionCall": {
                                    "name": call.name,
                                    "args": args,
                                }
                            }),
                        );
                    }
                }
            }
            History::Tool { name, content, .. } => {
                push(
                    "user",
                    json!({
                        "functionResponse": {
                            "name": name,
                            "response": { "result": content },
                        }
                    }),
                );
            }
        }
    }
    grouped
        .into_iter()
        .map(|(role, parts)| json!({ "role": role, "parts": parts }))
        .collect()
}

fn chat_gemini(
    def: &ProviderDef,
    base: &str,
    api_key: &str,
    model: &str,
    system: &str,
    history: &[History],
    tools: &[ToolSpec],
    thinking: &str,
    cancel: &CancelToken,
    on_text: &mut dyn FnMut(&str),
) -> Result<ChatResponse, String> {
    let model_id = model.trim().strip_prefix("models/").unwrap_or(model.trim());
    let url = format!("{base}/models/{model_id}:generateContent");
    let mut body = json!({
        "systemInstruction": { "parts": [{ "text": system }] },
        "contents": gemini_contents(history),
    });
    let effort = thinking.trim();
    if !effort.is_empty() && !matches!(effort, "default" | "off") {
        let budget = match effort {
            "low" => 1024,
            "medium" => 4096,
            "high" => 8192,
            _ => 4096,
        };
        body["generationConfig"] = json!({
            "thinkingConfig": { "thinkingBudget": budget }
        });
    }
    if !tools.is_empty() {
        let declarations: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.schema,
                })
            })
            .collect();
        body["tools"] = json!([{ "functionDeclarations": declarations }]);
    }
    let headers = auth_headers(def, api_key, false);
    let config = request_config(&url, &headers, Some(&body.to_string()));
    let (_status, raw) = curl_run(config, cancel, |_| {})?;
    let value: Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("invalid JSON response: {e}"))?;
    if value.get("error").is_some() {
        return Err(extract_error(&value));
    }
    let candidate = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .ok_or_else(|| {
            value
                .get("promptFeedback")
                .and_then(|p| p.get("blockReason"))
                .and_then(Value::as_str)
                .map(|reason| format!("Gemini blocked the prompt: {reason}"))
                .unwrap_or_else(|| "Gemini returned no candidates".to_string())
        })?;
    let parts = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let usage = value
        .get("usageMetadata")
        .or_else(|| value.get("usage_metadata"))
        .map(|found| {
            usage_from_fields(
                found,
                &["promptTokenCount", "prompt_token_count"],
                &["candidatesTokenCount", "candidates_token_count"],
                &["totalTokenCount", "total_token_count"],
            )
        })
        .unwrap_or_default();
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            content.push_str(text);
        }
        let call = part
            .get("functionCall")
            .or_else(|| part.get("function_call"));
        if let Some(call) = call {
            let name = call
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !name.is_empty() {
                let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(ToolCall {
                    id: format!("call_{index}"),
                    name,
                    arguments: args.to_string(),
                });
            }
        }
    }
    if content.trim().is_empty() && tool_calls.is_empty() {
        return Err("Gemini returned an empty response".to_string());
    }
    if !content.is_empty() {
        on_text(&content);
    }
    Ok(ChatResponse {
        content,
        reasoning: String::new(),
        tool_calls,
        gemini_parts: Some(parts),
        usage,
    })
}
