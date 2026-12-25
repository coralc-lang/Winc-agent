use std::thread;

use serde_json::{json, Value};

use crate::history;
use crate::protocol::Outbox;
use crate::providers;
use crate::state::{CancelToken, History, Shared};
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

fn parse_json_response(text: &str) -> Value {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return value;
    }
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if end > start {
                if let Ok(value) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                    return value;
                }
            }
        }
    }
    json!({ "summary": trimmed })
}

pub fn start(shared: &Shared, outbox: &Outbox, manual: bool, instructions: &str) {
    let snapshot = {
        let Ok(mut state) = shared.lock() else { return };
        if state.busy {
            if manual {
                state.chat_status = "Stop the current agent work before compacting.".to_string();
                drop(state);
                ui::render(shared, outbox);
            }
            return;
        }
        let def = state.provider();
        let base_url = state.config.base_url(&def);
        let api_key = state.config.api_key_for(&def);
        let model = state.config.model_for(&def);
        if base_url.is_empty()
            || (def.needs_key && api_key.trim().is_empty())
            || state.models.is_empty()
            || model.trim().is_empty()
        {
            if manual {
                state.chat_status =
                    "Configure provider, API key, and model in Agent Settings first.".to_string();
                drop(state);
                ui::render(shared, outbox);
            }
            return;
        }
        let context = history::model_history(&state);
        if context.is_empty() {
            if manual {
                state.chat_status = "Nothing to compact yet.".to_string();
                drop(state);
                ui::render(shared, outbox);
            }
            return;
        }
        let thinking = state.config.thinking.clone();
        let workspace = state.workspace.clone();
        let cancel = CancelToken::new();
        state.busy = true;
        state.pending = None;
        state.near_end = true;
        state.chat_status = "Compacting conversation into JSON…".to_string();
        state.cancel = Some(cancel.clone());
        (
            def,
            base_url,
            api_key,
            model,
            thinking,
            workspace,
            context,
            cancel,
            instructions.trim().to_string(),
        )
    };
    ui::render(shared, outbox);
    let shared = shared.clone();
    let outbox = outbox.clone();
    thread::spawn(move || {
        let (def, base_url, api_key, model, thinking, workspace, context, cancel, instructions) =
            snapshot;
        let system = "You compact a coding conversation so a fresh model can continue immediately without re-reading the repository. Return ONLY a valid JSON object, no prose and no markdown fences. Use this shape: {\"summary\": string, \"repo_overview\": string, \"todos\": [{\"id\": string, \"text\": string, \"status\": \"pending\"|\"in_progress\"|\"done\"|\"blocked\"|\"cancelled\"}], \"tasks\": [{\"title\": string, \"status\": \"todo\"|\"in_progress\"|\"done\"|\"blocked\", \"details\": string}], \"decisions\": [string], \"files\": [string], \"important_context\": [string], \"next_steps\": [string], \"open_questions\": [string]}. Preserve exact task state, important file paths, commands, decisions, constraints, and unresolved problems. Keep it dense and accurate.";
        let transcript =
            serde_json::to_string_pretty(&context).unwrap_or_else(|_| format!("{:?}", context));
        let mut user = String::new();
        user.push_str("Compact the following conversation history into the required JSON object.");
        if !instructions.is_empty() {
            user.push_str("\nAdditional compaction instructions: ");
            user.push_str(&instructions);
        }
        user.push_str("\n\nConversation (JSON):\n");
        user.push_str(&clip_chars(&transcript, 500_000));
        let messages = vec![History::User { content: user }];
        let mut on_text = |_text: &str| {};
        let result = providers::chat_completion(
            &def,
            &base_url,
            &api_key,
            &model,
            system,
            &messages,
            &[],
            &thinking,
            &cancel,
            &mut on_text,
        );
        match result {
            Ok(response) => {
                if cancel.is_cancelled() {
                    fail(&shared, &outbox, "Compaction stopped.", manual, false);
                    return;
                }
                let value = parse_json_response(&response.content);
                let saved =
                    history::save_compaction(workspace.as_deref(), &value, &model, &instructions);
                match saved {
                    Ok(path) => {
                        let display = path.display().to_string();
                        let context_json = serde_json::to_string(&value)
                            .unwrap_or_else(|_| response.content.clone());
                        {
                            let Ok(mut state) = shared.lock() else { return };
                            state.usage.input_tokens += response.usage.input_tokens;
                            state.usage.output_tokens += response.usage.output_tokens;
                            state.usage.total_tokens += response.usage.total_tokens;
                            state.compacted_context = Some(context_json);
                            state.history.push(History::Assistant {
                                content: format!(
                                    "**Context compacted.** JSON summary saved to `{display}`."
                                ),
                                tool_calls: Vec::new(),
                                gemini_parts: None,
                                reasoning: String::new(),
                            });
                            state.compacted_until = state.history.len();
                            state.last_context_tokens = 0;
                            state.busy = false;
                            state.cancel = None;
                            state.pending = None;
                            state.chat_status = "Context compacted.".to_string();
                            state.near_end = true;
                        }
                        history::save_current(&shared);
                        ui::render(&shared, &outbox);
                        if manual {
                            ui::notify(&outbox, "Context compacted.", false);
                        }
                    }
                    Err(error) => {
                        fail(
                            &shared,
                            &outbox,
                            &format!("Compaction save failed: {error}"),
                            manual,
                            true,
                        );
                    }
                }
            }
            Err(error) => {
                if cancel.is_cancelled() || error == "cancelled" {
                    fail(&shared, &outbox, "Compaction stopped.", manual, false);
                } else {
                    fail(
                        &shared,
                        &outbox,
                        &format!("Compaction failed: {}", clip_chars(&error, 300)),
                        manual,
                        true,
                    );
                }
            }
        }
    });
}

fn fail(shared: &Shared, outbox: &Outbox, message: &str, manual: bool, error: bool) {
    if let Ok(mut state) = shared.lock() {
        state.busy = false;
        state.cancel = None;
        state.pending = None;
        state.chat_status = message.to_string();
    }
    ui::render(shared, outbox);
    if manual || error {
        ui::notify(outbox, message, error);
    }
}

pub fn maybe_auto(shared: &Shared, outbox: &Outbox) {
    let should = {
        let Ok(state) = shared.lock() else { return };
        if state.busy {
            return;
        }
        let since = state.history.len().saturating_sub(state.compacted_until);
        let message_trigger = state.config.compact_every > 0 && since >= state.config.compact_every;
        let context_tokens = if state.last_context_tokens > 0 {
            state.last_context_tokens
        } else {
            let context = history::model_history(&state);
            let text = serde_json::to_string(&context).unwrap_or_default();
            (text.len() as u64) / 4 + 800
        };
        let token_trigger = state.config.compact_after_tokens > 0
            && context_tokens >= state.config.compact_after_tokens;
        message_trigger || token_trigger
    };
    if should {
        start(shared, outbox, false, "");
    }
}
