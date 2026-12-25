use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::ProviderDef;
use crate::history;
use crate::protocol::Outbox;
use crate::providers;
use crate::state::{CancelToken, History, PendingPermission, Shared, ToolCall};
use crate::tools::{self, Mutation, ToolResult};
use crate::ui;

fn clip_chars(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i >= max {
            out.push_str("…");
            break;
        }
        out.push(c);
    }
    out
}

fn system_prompt(workspace: Option<&Path>) -> String {
    let root = workspace
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(no folder open)".to_string());
    format!(
        "You are Winc Agent, an AI coding assistant running inside the Winc editor.\nWorkspace root: {root}\n\nUse the provided tools to inspect the workspace and make changes. Read files before editing them. Prefer small, targeted edits. Mutating tools (write_file, replace_in_file, run_command) require explicit user approval in the Winc Agent panel; if a tool is denied, do not silently retry it. Use non-interactive commands and explain risky or destructive actions. Never access paths outside the workspace. Keep answers concise and mention file paths when you make changes.\nFor multi-step work, call set_todos to keep the chat's todo list current; mark finished items as done."
    )
}

pub fn submit_prompt(shared: &Shared, outbox: &Outbox, submitted: Option<&str>) {
    let (def, base_url, api_key, model, thinking, cancel, workspace) = {
        let Ok(mut state) = shared.lock() else { return };
        let prompt = submitted
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| state.input.trim().to_string());
        if prompt.is_empty() {
            if state.busy {
                return;
            }
            state.chat_status = "Type a message first.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        if prompt.starts_with('/') {
            drop(state);
            crate::commands::handle(shared, outbox, &prompt);
            return;
        }
        if state.busy {
            return;
        }
        let def = state.provider();
        let base_url = state.config.base_url(&def);
        let api_key = state.config.api_key_for(&def);
        let model = state.config.model_for(&def);
        if base_url.is_empty() {
            state.chat_status =
                "Configure the provider Base URL in Agent Settings first.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        if def.needs_key && api_key.trim().is_empty() {
            state.chat_status = format!("Add an API key for {} in Agent Settings first.", def.name);
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        if state.models.is_empty() || model.trim().is_empty() {
            state.chat_status = "Load models in Agent Settings first.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        state.history.push(History::User { content: prompt });
        state.input.clear();
        state.busy = true;
        state.pending = None;
        state.near_end = true;
        state.chat_status = "Thinking…".to_string();
        let cancel = CancelToken::new();
        state.cancel = Some(cancel.clone());
        let workspace = state.workspace.clone();
        let thinking = state.config.thinking.clone();
        (def, base_url, api_key, model, thinking, cancel, workspace)
    };
    history::save_current(shared);
    ui::set_input(shared, outbox, "agent", "prompt", "");
    ui::render(shared, outbox);
    let shared = shared.clone();
    let outbox = outbox.clone();
    thread::spawn(move || {
        run_agent_loop(
            shared, outbox, &def, base_url, api_key, model, &thinking, cancel, workspace,
        );
    });
}

fn finish(shared: &Shared, outbox: &Outbox, status: &str) {
    if let Ok(mut state) = shared.lock() {
        state.busy = false;
        state.cancel = None;
        state.pending = None;
        state.chat_status = status.to_string();
    }
    history::save_current(shared);
    ui::render(shared, outbox);
}

fn run_agent_loop(
    shared: Shared,
    outbox: Outbox,
    def: &ProviderDef,
    base_url: String,
    api_key: String,
    model: String,
    thinking: &str,
    cancel: CancelToken,
    workspace: Option<PathBuf>,
) {
    let system = system_prompt(workspace.as_deref());
    let tool_specs = tools::specs();
    let mut max_iterations = state_max_iterations(&shared);

    let mut iteration = 0usize;
    loop {
        if iteration >= max_iterations {
            let asked_to_continue = ask_to_continue(&shared, &outbox, max_iterations, &cancel);
            if !asked_to_continue {
                finish(&shared, &outbox, "Stopped: iteration limit");
                return;
            }
            iteration = 0;
            let new_cap = state_max_iterations(&shared);
            if new_cap != max_iterations {
                max_iterations = new_cap;
            }
            {
                let Ok(mut state) = shared.lock() else { return };
                state.chat_status = "Continuing…".to_string();
            }
            ui::render(&shared, &outbox);
        }
        if cancel.is_cancelled() {
            finish(&shared, &outbox, "Stopped.");
            return;
        }
        let history_snapshot = {
            let Ok(state) = shared.lock() else { return };
            history::model_history(&state)
        };
        {
            let Ok(mut state) = shared.lock() else { return };
            state.chat_status = if iteration == 0 {
                "Thinking…".to_string()
            } else {
                "Working…".to_string()
            };
            state.history.push(History::Assistant {
                content: String::new(),
                tool_calls: Vec::new(),
                reasoning: String::new(),
                gemini_parts: None,
            });
        }
        ui::render(&shared, &outbox);

        let mut last_render = Instant::now() - Duration::from_millis(200);
        let mut on_text = |text: &str| {
            let due = {
                let Ok(mut state) = shared.lock() else { return };
                if let Some(History::Assistant { content, .. }) = state.history.last_mut() {
                    *content = text.to_string();
                }
                if last_render.elapsed() >= Duration::from_millis(140) {
                    last_render = Instant::now();
                    true
                } else {
                    false
                }
            };
            if due {
                ui::render(&shared, &outbox);
            }
        };

        let result = providers::chat_completion(
            def,
            &base_url,
            &api_key,
            &model,
            &system,
            &history_snapshot,
            &tool_specs,
            thinking,
            &cancel,
            &mut on_text,
        );
        drop(on_text);

        let response = match result {
            Ok(response) => response,
            Err(error) => {
                if cancel.is_cancelled() || error == "cancelled" {
                    finish(&shared, &outbox, "Stopped.");
                    return;
                }
                if let Ok(mut state) = shared.lock() {
                    if let Some(History::Assistant {
                        content,
                        tool_calls,
                        ..
                    }) = state.history.last()
                    {
                        if content.is_empty() && tool_calls.is_empty() {
                            state.history.pop();
                        }
                    }
                    state.chat_status = format!("Error: {}", clip_chars(&error, 500));
                    state.busy = false;
                    state.cancel = None;
                    state.pending = None;
                }
                history::save_current(&shared);
                ui::render(&shared, &outbox);
                ui::notify(
                    &outbox,
                    &format!("Winc Agent error: {}", clip_chars(&error, 300)),
                    true,
                );
                return;
            }
        };

        {
            let Ok(mut state) = shared.lock() else { return };
            if let Some(History::Assistant {
                content,
                tool_calls,
                gemini_parts,
                reasoning,
            }) = state.history.last_mut()
            {
                *content = response.content.clone();
                *tool_calls = response.tool_calls.clone();
                *gemini_parts = response.gemini_parts.clone();
                *reasoning = response.reasoning.clone();
            }
            state.usage.input_tokens += response.usage.input_tokens;
            state.usage.output_tokens += response.usage.output_tokens;
            state.usage.total_tokens += response.usage.total_tokens;
            let context_tokens = response.usage.input_tokens + response.usage.output_tokens;
            if context_tokens > 0 {
                state.last_context_tokens = context_tokens;
            }
            state.chat_status = if !response.reasoning.trim().is_empty() {
                format!("Thinking: {}", clip_chars(response.reasoning.trim(), 500))
            } else if response.tool_calls.is_empty() {
                String::new()
            } else {
                "Working…".to_string()
            };
        }
        history::save_current(&shared);
        ui::render(&shared, &outbox);

        if response.tool_calls.is_empty() {
            finish(&shared, &outbox, "");
            crate::compact::maybe_auto(&shared, &outbox);
            return;
        }

        for call in response.tool_calls {
            if cancel.is_cancelled() {
                finish(&shared, &outbox, "Stopped.");
                return;
            }
            let item =
                match handle_tool_call(&shared, &outbox, &call, workspace.as_deref(), &cancel) {
                    Ok(result) => History::Tool {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        content: result.model_content,
                        summary: result.summary,
                        diff: result.diff,
                        output: result.output,
                        language: result.language,
                    },
                    Err(error) => {
                        if cancel.is_cancelled() || error == "cancelled" {
                            finish(&shared, &outbox, "Stopped.");
                            return;
                        }
                        History::Tool {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: format!("Error: {error}"),
                            summary: format!("error: {}", clip_chars(&error, 160)),
                            diff: None,
                            output: None,
                            language: None,
                        }
                    }
                };
            {
                let Ok(mut state) = shared.lock() else { return };
                state.history.push(item);
                state.chat_status = "Thinking…".to_string();
            }
            history::save_current(&shared);
            ui::render(&shared, &outbox);
            if cancel.is_cancelled() {
                finish(&shared, &outbox, "Stopped.");
                return;
            }
        }
        iteration += 1;
    }
}

fn state_max_iterations(shared: &Shared) -> usize {
    shared
        .lock()
        .map(|state| state.config.max_iterations())
        .unwrap_or(64)
        .clamp(1, 500)
}

fn ask_to_continue(
    shared: &Shared,
    outbox: &Outbox,
    max_iterations: usize,
    cancel: &CancelToken,
) -> bool {
    let (tx, rx) = mpsc::channel::<bool>();
    {
        let Ok(mut state) = shared.lock() else {
            return false;
        };
        state.pending = Some(PendingPermission {
            description: format!(
                "Used {max_iterations} tool rounds. Continue for another {max_iterations}?"
            ),
            detail: None,
            is_diff: false,
            category: "iterations".to_string(),
            allow_label: Some("Continue".to_string()),
            deny_label: Some("Stop".to_string()),
            reply: tx,
        });
        state.chat_status = "Waiting to continue…".to_string();
    }
    ui::render(shared, outbox);
    let allow = rx.recv().unwrap_or(false);
    if allow && cancel.is_cancelled() {
        return false;
    }
    allow
}

fn parse_args(call: &ToolCall) -> Result<Value, String> {
    let raw = call.arguments.trim();
    if raw.is_empty() {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| format!("invalid JSON arguments for {}: {e}", call.name))?;
    if value.as_object().is_none() {
        return Err(format!("arguments for {} must be a JSON object", call.name));
    }
    Ok(value)
}

fn handle_tool_call(
    shared: &Shared,
    outbox: &Outbox,
    call: &ToolCall,
    workspace: Option<&Path>,
    cancel: &CancelToken,
) -> Result<ToolResult, String> {
    let args = parse_args(call)?;
    match call.name.as_str() {
        "set_todos" => {
            let todos = args
                .get("todos")
                .and_then(Value::as_array)
                .ok_or_else(|| "set_todos requires a todos array".to_string())?;
            let mut parsed = Vec::new();
            for item in todos {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                parsed.push(crate::state::TodoItem {
                    id: item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    text,
                    status: item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("pending")
                        .to_string(),
                });
            }
            let summary = {
                let Ok(mut state) = shared.lock() else {
                    return Err("state lock poisoned".to_string());
                };
                state.apply_todos(parsed);
                format!("{} todos updated", state.todos.len())
            };
            history::save_current(shared);
            ui::render(shared, outbox);
            Ok(ToolResult {
                model_content: format!("Todo list updated: {summary}."),
                summary,
                diff: None,
                output: None,
                language: None,
            })
        }
        "read_file" | "list_files" | "search_text" => {
            let result = tools::run_read_tool(&call.name, &args, workspace)?;
            {
                let mut state = shared
                    .lock()
                    .map_err(|_| "state lock poisoned".to_string())?;
                state.chat_status = format!("{}…", result.summary);
            }
            ui::render(shared, outbox);
            Ok(result)
        }
        "write_file" | "replace_in_file" | "run_command" => {
            let mutation = tools::prepare_mutation(&call.name, &args, workspace)?;
            if mutation.is_noop() {
                return tools::apply_mutation(mutation, cancel);
            }
            let old_new = match &mutation {
                Mutation::Write {
                    path,
                    rel,
                    old,
                    new,
                    ..
                } => Some((path.clone(), rel.clone(), old.clone(), new.clone())),
                _ => None,
            };
            let auto_approve = {
                let state = shared
                    .lock()
                    .map_err(|_| "state lock poisoned".to_string())?;
                state.config.yolo
                    || match &mutation {
                        Mutation::Write { .. } => state.config.auto_approve_edits,
                        Mutation::Command { .. } => state.config.auto_approve_commands,
                        Mutation::Noop { .. } => true,
                    }
            };
            if auto_approve {
                {
                    let mut state = shared
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    state.chat_status = "Applying…".to_string();
                }
                ui::render(shared, outbox);
            } else {
                let category = match &mutation {
                    Mutation::Write { .. } => "edits",
                    Mutation::Command { .. } => "commands",
                    Mutation::Noop { .. } => "",
                }
                .to_string();
                let (description, detail, is_diff) = mutation.permission();
                let (tx, rx) = mpsc::channel::<bool>();
                {
                    let mut state = shared
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    state.pending = Some(PendingPermission {
                        description,
                        detail,
                        is_diff,
                        category,
                        allow_label: None,
                        deny_label: None,
                        reply: tx,
                    });
                    state.chat_status = "Waiting for permission…".to_string();
                }
                ui::render(shared, outbox);
                let allow = rx.recv().unwrap_or(false);
                {
                    let mut state = shared
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    state.pending = None;
                    state.chat_status = if allow {
                        "Applying…".to_string()
                    } else {
                        "Permission denied.".to_string()
                    };
                }
                ui::render(shared, outbox);
                if !allow {
                    return Ok(ToolResult {
                        model_content: "Permission denied by the user. Do not retry the same action; explain why it is needed or choose a safer alternative.".to_string(),
                        summary: "permission denied".to_string(),
                        diff: None,
                        output: None,
                        language: None,
                    });
                }
            }
            if cancel.is_cancelled() {
                return Err("cancelled".to_string());
            }
            let result = tools::apply_mutation(mutation, cancel)?;
            if let Some((path, rel, old, new)) = old_new {
                let change = {
                    let mut state = shared
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    let existing = state
                        .file_changes
                        .iter()
                        .position(|change| change.path == path)
                        .map(|index| state.file_changes.remove(index));
                    let (id, base_old) = match existing {
                        Some(change) => (change.id, change.old),
                        None => {
                            state.change_counter += 1;
                            (format!("change-{}", state.change_counter), old)
                        }
                    };
                    let change = crate::changes::build_change(id, path, rel, base_old, new);
                    state.file_changes.push(change.clone());
                    if state.file_changes.len() > 30 {
                        let drop = state.file_changes.len() - 30;
                        state.file_changes.drain(0..drop);
                    }
                    change
                };
                crate::changes::open_change(shared, outbox, &change.id);
            }
            Ok(result)
        }
        other => Err(format!("unknown tool: {other}")),
    }
}
