use serde_json::{json, Value};

use crate::protocol::Outbox;
use crate::state::{format_tokens, AppState, History, Shared};

fn clip_chars(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i >= max {
            out.push_str("\n…");
            break;
        }
        out.push(c);
    }
    out
}

fn fence(language: &str, body: &str, max: usize) -> String {
    let body = clip_chars(body, max);
    let mut out = String::new();
    out.push_str("```");
    out.push_str(language);
    out.push('\n');
    out.push_str(&body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("```");
    out
}

fn chat_nodes(state: &AppState) -> Vec<Value> {
    let mut nodes: Vec<Value> = Vec::new();
    let busy = state.busy;
    let provider_name = state.provider().name;
    let model_label = if state.models.is_empty() || state.model().trim().is_empty() {
        "No model loaded".to_string()
    } else {
        state.model()
    };
    let mut effort_label = if state.config.thinking.trim().is_empty() {
        String::new()
    } else {
        format!(" · {} effort", state.config.thinking)
    };
    if state.config.yolo {
        effort_label.push_str(" · YOLO");
    }
    let active_title = state
        .session_id
        .as_ref()
        .and_then(|id| {
            state
                .sessions
                .iter()
                .find(|session| &session.id == id)
                .map(|session| session.title.clone())
        })
        .unwrap_or_else(|| "New chat".to_string());

    nodes.push(json!({
        "type": "box",
        "direction": "row",
        "gap": 8,
        "children": [
            {
                "type": "text",
                "spans": [{ "text": "CHAT", "bold": true }]
            },
            {
                "type": "button",
                "id": "new_chat",
                "text": "New chat",
                "tooltip": "New chat",
                "icon": "winc:add",
                "compact": true,
                "disabled": busy
            },
            {
                "type": "button",
                "id": "toggle_sessions",
                "text": "Chats",
                "tooltip": "Saved chats",
                "icon": "winc:history",
                "compact": true
            },
            {
                "type": "button",
                "id": "open_settings",
                "text": "Settings",
                "tooltip": "Agent Settings",
                "icon": "winc:configure",
                "compact": true
            }
        ]
    }));
    nodes.push(json!({
        "type": "box",
        "direction": "row",
        "gap": 8,
        "children": [
            {
                "type": "text",
                "spans": [
                    { "text": active_title, "bold": true },
                    { "text": format!("   {provider_name} · {model_label}{effort_label}"), "dim": true }
                ]
            },
            {
                "type": "button",
                "id": "delete_chat",
                "text": "Delete chat",
                "tooltip": "Delete current chat",
                "icon": "winc:delete",
                "compact": true,
                "disabled": busy || state.session_id.is_none()
            }
        ]
    }));

    let mut messages: Vec<Value> = Vec::new();
    if state.sessions_open {
        let mut items: Vec<Value> = vec![
            json!({ "type": "text", "spans": [{ "text": "CHATS", "bold": true }] }),
            json!({
                "type": "box",
                "direction": "row",
                "click": true,
                "id": "new_chat_list",
                "gap": 8,
                "children": [
                    {
                        "type": "text",
                        "spans": [{ "text": "New chat", "bold": true }]
                    }
                ]
            }),
        ];
        if state.sessions.is_empty() {
            items.push(json!({ "type": "text", "muted": true, "text": "No saved chats yet." }));
        } else {
            for (index, session) in state.sessions.iter().enumerate() {
                let active = state
                    .session_id
                    .as_ref()
                    .is_some_and(|id| id == &session.id);
                let title = clip_chars(session.title.trim(), 48);
                items.push(json!({
                    "type": "box",
                    "direction": "row",
                    "gap": 6,
                    "children": [
                        {
                            "type": "box",
                            "direction": "row",
                            "click": true,
                            "selected": active,
                            "id": format!("session_open_{index}"),
                            "gap": 8,
                            "children": [
                                {
                                    "type": "text",
                                    "spans": [
                                        { "text": title, "bold": active },
                                        { "text": format!("  {} msgs", session.message_count), "dim": true }
                                    ]
                                }
                            ]
                        },
                        {
                            "type": "button",
                            "id": format!("session_delete_{index}"),
                            "text": "Delete",
                            "tooltip": "Delete chat",
                            "icon": "winc:delete",
                            "compact": true,
                            "disabled": busy
                        }
                    ]
                }));
            }
        }
        messages.push(json!({
            "type": "box",
            "style": "card",
            "gap": 6,
            "children": items
        }));
    }
    if state.models.is_empty() {
        messages.push(json!({
            "type": "text",
            "muted": true,
            "text": "Open Agent Settings from the status bar (sliders icon) to add a provider API key and load models."
        }));
    }
    if state.history.is_empty() && state.pending.is_none() {
        messages.push(json!({
            "type": "text",
            "muted": true,
            "text": "Ask Agent to explain, edit, or run something in this workspace."
        }));
    }

    let start = state.history.len().saturating_sub(36);
    for item in &state.history[start..] {
        match item {
            History::User { content } => {
                if content.trim().is_empty() {
                    continue;
                }
                messages.push(json!({
                    "type": "box",
                    "direction": "row",
                    "gap": 0,
                    "children": [
                        { "type": "box", "children": [] },
                        {
                            "type": "box",
                            "style": "card",
                            "children": [
                                {
                                    "type": "markdown",
                                    "source": clip_chars(content, 12_000)
                                }
                            ]
                        }
                    ]
                }));
            }
            History::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.trim().is_empty() {
                    messages.push(json!({
                        "type": "markdown",
                        "source": clip_chars(content, 16_000)
                    }));
                }
                if !tool_calls.is_empty() {
                    let names: Vec<String> =
                        tool_calls.iter().map(|call| call.name.clone()).collect();
                    messages.push(json!({
                        "type": "text",
                        "muted": true,
                        "text": format!("Running {}", names.join(", "))
                    }));
                }
            }
            History::Tool {
                content,
                summary,
                diff,
                output,
                language,
                ..
            } => {
                if let Some(_diff) = diff {
                    messages.push(json!({
                        "type": "text",
                        "muted": true,
                        "text": clip_chars(summary, 300)
                    }));
                } else if let Some(lang) = language {
                    messages.push(json!({
                        "type": "box",
                        "style": "card",
                        "gap": 6,
                        "children": [
                            { "type": "text", "muted": true, "text": clip_chars(summary, 300) },
                            { "type": "markdown", "source": fence(lang, content, 14_000) }
                        ]
                    }));
                } else if let Some(output) = output {
                    if !output.trim().is_empty() {
                        messages.push(json!({
                            "type": "box",
                            "style": "card",
                            "gap": 6,
                            "children": [
                                { "type": "text", "muted": true, "text": clip_chars(summary, 300) },
                                { "type": "markdown", "source": fence("text", output, 4_000) }
                            ]
                        }));
                    } else {
                        messages.push(json!({
                            "type": "text",
                            "muted": true,
                            "text": clip_chars(summary, 300)
                        }));
                    }
                } else if content.starts_with("Error:") {
                    messages.push(json!({
                        "type": "text",
                        "muted": true,
                        "text": clip_chars(content, 1_000)
                    }));
                } else {
                    messages.push(json!({
                        "type": "text",
                        "muted": true,
                        "text": clip_chars(summary, 300)
                    }));
                }
            }
        }
    }

    if let Some(pending) = &state.pending {
        let mut children: Vec<Value> = vec![json!({
            "type": "markdown",
            "source": format!("**Permission required**\n\n{}", clip_chars(&pending.description, 1_000))
        })];
        if let Some(detail) = &pending.detail {
            let source = if pending.is_diff {
                fence("diff", detail, 16_000)
            } else {
                fence("text", detail, 4_000)
            };
            children.push(json!({ "type": "markdown", "source": source }));
        }
        children.push(json!({
            "type": "box",
            "direction": "row",
            "gap": 8,
            "children": [
                { "type": "button", "id": "perm_allow", "text": "Allow", "primary": true },
                { "type": "button", "id": "perm_deny", "text": "Deny" }
            ]
        }));
        messages.push(json!({
            "type": "box",
            "style": "card",
            "gap": 8,
            "children": children
        }));
    }
    if !state.chat_status.trim().is_empty() {
        messages.push(json!({
            "type": "text",
            "muted": true,
            "text": clip_chars(&state.chat_status, 500)
        }));
    }
    if !state.file_changes.is_empty() {
        let files = state.file_changes.len();
        let mut total_added = 0usize;
        let mut total_removed = 0usize;
        let mut all_accepted = true;
        let mut all_rejected = true;
        for change in &state.file_changes {
            let (added, removed) = crate::changes::stats(change);
            total_added += added;
            total_removed += removed;
            all_accepted &= change.hunks.iter().all(|hunk| hunk.accepted);
            all_rejected &= change.hunks.iter().all(|hunk| !hunk.accepted);
        }
        let mut card: Vec<Value> = vec![json!({
            "type": "box",
            "direction": "row",
            "gap": 8,
            "children": [
                {
                    "type": "text",
                    "spans": [
                        { "text": format!("{files} file{} changed", if files == 1 { "" } else { "s" }), "bold": true },
                        { "text": format!("   +{total_added} -{total_removed}"), "dim": true }
                    ]
                },
                {
                    "type": "button",
                    "id": "change_keep_all",
                    "text": "Keep",
                    "primary": true,
                    "disabled": busy || all_accepted
                },
                {
                    "type": "button",
                    "id": "change_undo_all",
                    "text": "Undo",
                    "disabled": busy || all_rejected
                }
            ]
        })];
        for change in &state.file_changes {
            let (added, removed) = crate::changes::stats(change);
            let all_accepted = change.hunks.iter().all(|hunk| hunk.accepted);
            let all_rejected = change.hunks.iter().all(|hunk| !hunk.accepted);
            card.push(json!({
                "type": "box",
                "direction": "row",
                "gap": 6,
                "children": [
                    {
                        "type": "box",
                        "direction": "row",
                        "click": true,
                        "id": format!("open_change_diff_{}", change.id),
                        "gap": 8,
                        "children": [
                            {
                                "type": "text",
                                "spans": [
                                    { "text": format!("• {}", change.rel), "bold": !all_rejected, "dim": all_rejected },
                                    { "text": format!("  +{added} -{removed}"), "dim": true }
                                ]
                            }
                        ]
                    },
                    {
                        "type": "button",
                        "id": format!("change_accept_all_{}", change.id),
                        "text": "Keep this file",
                        "tooltip": "Keep this file",
                        "icon": "winc:check",
                        "compact": true,
                        "disabled": busy || all_accepted
                    },
                    {
                        "type": "button",
                        "id": format!("change_reject_all_{}", change.id),
                        "text": "Undo this file",
                        "tooltip": "Undo this file",
                        "icon": "winc:restart",
                        "compact": true,
                        "disabled": busy || all_rejected
                    }
                ]
            }));
        }
        messages.push(json!({
            "type": "box",
            "style": "card",
            "gap": 6,
            "children": card
        }));
    }
    let suggestions = crate::commands::matching(&state.input);
    if !suggestions.is_empty() {
        messages.push(json!({
            "type": "text",
            "muted": true,
            "text": "Commands — click to insert, or press Enter"
        }));
        for (name, description) in suggestions {
            messages.push(json!({
                "type": "button",
                "id": format!("slash_{name}"),
                "text": format!("/{name}  — {description}")
            }));
        }
    }
    messages.push(json!({ "type": "separator", "id": "scroll_end" }));
    nodes.push(json!({
        "type": "box",
        "id": "messages",
        "grow": true,
        "gap": 14,
        "children": messages
    }));

    let right_button = if busy {
        json!({
            "type": "button",
            "id": "stop",
            "text": "Stop",
            "tooltip": "Stop",
            "icon": "winc:stop",
            "compact": true
        })
    } else {
        json!({
            "type": "button",
            "id": "send",
            "text": "Send",
            "tooltip": "Send",
            "icon": "winc:send",
            "compact": true
        })
    };
    nodes.push(json!({
        "type": "box",
        "style": "card",
        "gap": 8,
        "children": [
            {
                "type": "text",
                "muted": true,
                "spans": [
                    { "text": "Tip: ", "bold": true },
                    { "text": "Use / for commands, /compact to summarize, /model to switch models." }
                ]
            },
            {
                "type": "input",
                "id": "prompt",
                "multiline": true,
                "submit": "enter",
                "placeholder": "Describe what to build…",
                "tooltip": "Enter sends · Shift+Enter newline"
            },
            {
                "type": "box",
                "direction": "row",
                "gap": 8,
                "children": [
                    {
                        "type": "button",
                        "id": "new_chat_composer",
                        "text": "New chat",
                        "tooltip": "New chat",
                        "icon": "winc:add",
                        "compact": true,
                        "disabled": busy
                    },
                    { "type": "box", "children": [] },
                    right_button
                ]
            }
        ]
    }));
    let workspace_name = state
        .workspace
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".to_string());
    let context_label = if state.last_context_tokens > 0 {
        format_tokens(state.last_context_tokens)
    } else {
        "–".to_string()
    };
    let place = format!(
        "Local · {} · {} in / {} out · ctx {}",
        workspace_name,
        format_tokens(state.usage.input_tokens),
        format_tokens(state.usage.output_tokens),
        context_label
    );
    nodes.push(json!({
        "type": "box",
        "direction": "row",
        "gap": 8,
        "children": [
            { "type": "text", "muted": true, "text": clip_chars(&place, 140) },
            {
                "type": "select",
                "id": "permission_mode",
                "kind": "dropdown",
                "compact": true,
                "options": [
                    "Default permissions",
                    "Auto-approve edits",
                    "Auto-approve commands",
                    "Allow all (YOLO)"
                ],
                "value": state.permission_mode_index()
            }
        ]
    }));
    nodes
}

fn settings_nodes(state: &AppState, inline: bool) -> Vec<Value> {
    let mut nodes: Vec<Value> = Vec::new();
    let def = state.provider();
    let providers = crate::config::providers(&state.config);
    let provider_options: Vec<String> = providers.iter().map(|p| p.name.clone()).collect();
    let model_options = if state.models.is_empty() {
        vec!["No models loaded".to_string()]
    } else {
        state.models.clone()
    };
    let model_disabled = state.models.is_empty();

    nodes.push(json!({
        "type": "text",
        "spans": [
            { "text": "Agent Settings", "bold": true },
            { "text": "   Provider, models, compaction, history", "dim": true }
        ]
    }));
    if inline {
        nodes.push(json!({
            "type": "button",
            "id": "close_settings",
            "text": "Back to chat",
            "icon": "winc:configure",
            "compact": true,
            "tooltip": "Back to chat"
        }));
    }
    if !state.settings_status.trim().is_empty() {
        nodes.push(json!({
            "type": "text",
            "muted": true,
            "text": clip_chars(&state.settings_status, 500)
        }));
    }

    let mut provider_card: Vec<Value> = vec![
        json!({ "type": "text", "spans": [{ "text": "Provider & model", "bold": true }] }),
        json!({ "type": "text", "muted": true, "text": "Provider" }),
        json!({
            "type": "select",
            "id": "provider",
            "kind": "dropdown",
            "compact": true,
            "options": provider_options,
            "value": state.provider_index()
        }),
        json!({ "type": "text", "muted": true, "text": "Model" }),
        json!({
            "type": "select",
            "id": "model",
            "kind": "dropdown",
            "compact": true,
            "disabled": model_disabled,
            "options": model_options,
            "value": state.model_index()
        }),
        json!({ "type": "text", "muted": true, "text": "Thinking strength" }),
        json!({
            "type": "select",
            "id": "thinking",
            "kind": "dropdown",
            "compact": true,
            "options": ["Default", "Low", "Medium", "High"],
            "value": state.thinking_index()
        }),
        json!({ "type": "text", "muted": true, "text": "API key" }),
        json!({
            "type": "input",
            "id": "api_key",
            "kind": "password",
            "placeholder": if def.needs_key { "Paste API key, then press Enter" } else { "Optional for this provider" },
        }),
        json!({
            "type": "button",
            "id": "save_key",
            "text": "Save key",
        }),
        json!({
            "type": "button",
            "id": "refresh_models",
            "text": "Load models",
        }),
    ];
    if def.id == "custom" {
        provider_card.push(json!({ "type": "text", "muted": true, "text": "Base URL" }));
        provider_card.push(json!({
            "type": "input",
            "id": "custom_base_url",
            "placeholder": "http://localhost:8000/v1",
            "value": state.custom_base_url_input,
        }));
        provider_card.push(json!({
            "type": "button",
            "id": "apply_url",
            "text": "Use URL",
        }));
    }
    nodes.push(json!({
        "type": "box",
        "style": "card",
        "gap": 8,
        "children": provider_card
    }));

    let mut custom_card: Vec<Value> = vec![
        json!({ "type": "text", "spans": [{ "text": "Custom providers", "bold": true }] }),
        json!({
            "type": "text",
            "muted": true,
            "text": "Add any OpenAI-compatible, Anthropic, or Gemini endpoint, including local models."
        }),
        json!({ "type": "text", "muted": true, "text": "Name" }),
        json!({
            "type": "input",
            "id": "new_provider_name",
            "value": state.new_provider_name,
            "placeholder": "e.g. Local vLLM",
        }),
        json!({ "type": "text", "muted": true, "text": "Base URL" }),
        json!({
            "type": "input",
            "id": "new_provider_url",
            "value": state.new_provider_url,
            "placeholder": "http://localhost:8000/v1",
        }),
        json!({
            "type": "input",
            "id": "new_provider_model",
            "value": state.new_provider_model,
            "placeholder": "Optional default model (fallback if /models is unavailable)",
        }),
        json!({ "type": "text", "muted": true, "text": "Protocol" }),
        json!({
            "type": "select",
            "id": "new_provider_protocol",
            "kind": "dropdown",
            "compact": true,
            "options": ["OpenAI-compatible", "Anthropic", "Google Gemini"],
            "value": state.new_provider_protocol.min(2)
        }),
        json!({
            "type": "button",
            "id": "add_provider",
            "text": "Add provider",
            "primary": true,
        }),
    ];
    for (index, (id, custom)) in state.config.custom_providers.iter().enumerate() {
        let protocol = if custom.protocol.is_empty() {
            "openai"
        } else {
            custom.protocol.as_str()
        };
        custom_card.push(json!({
            "type": "text",
            "muted": true,
            "text": format!("{}. {} — {} · {}", index + 1, custom.name, protocol, clip_chars(&custom.base_url, 80))
        }));
        custom_card.push(json!({
            "type": "button",
            "id": format!("remove_provider_{index}"),
            "text": format!("Remove {}", custom.name),
            "icon": "winc:delete",
            "compact": true,
            "tooltip": format!("Remove provider {} ({})", custom.name, id),
        }));
    }
    nodes.push(json!({
        "type": "box",
        "style": "card",
        "gap": 8,
        "children": custom_card
    }));

    let compact_path = crate::history::compaction_display_path(state.workspace.as_deref());
    nodes.push(json!({
        "type": "box",
        "style": "card",
        "gap": 8,
        "children": [
            { "type": "text", "spans": [{ "text": "Compaction", "bold": true }] },
            { "type": "text", "muted": true, "text": "Auto-compact interval" },
            {
                "type": "select",
                "id": "compact_every",
                "kind": "dropdown",
                "compact": true,
                "options": [
                    "Off",
                    "Every 10 messages",
                    "Every 20 messages",
                    "Every 40 messages",
                    "Every 80 messages"
                ],
                "value": state.compact_interval_index()
            },
            { "type": "text", "muted": true, "text": "Context token threshold (0 = off)" },
            {
                "type": "input",
                "id": "compact_tokens",
                "kind": "int",
                "value": state.compact_tokens_input,
                "placeholder": "e.g. 100000 (0 = off)",
                "tooltip": "Compact when the context reaches this many tokens. Press Enter to apply.",
            },
            { "type": "text", "muted": true, "text": "Compaction file" },
            { "type": "text", "muted": true, "text": clip_chars(&compact_path, 300) },
            {
                "type": "button",
                "id": "open_compaction",
                "text": "Open compaction JSON",
            }
        ]
    }));

    let history_path = crate::history::display_path(state.workspace.as_deref());
    nodes.push(json!({
        "type": "box",
        "style": "card",
        "gap": 8,
        "children": [
            { "type": "text", "spans": [{ "text": "History", "bold": true }] },
            { "type": "text", "muted": true, "text": "Storage location" },
            {
                "type": "select",
                "id": "history_location",
                "kind": "dropdown",
                "compact": true,
                "options": ["Local app data", "Workspace (.wincagent)"],
                "value": if state.config.history_in_workspace { 1 } else { 0 }
            },
            { "type": "text", "muted": true, "text": "History file" },
            { "type": "text", "muted": true, "text": clip_chars(&history_path, 300) },
            {
                "type": "button",
                "id": "open_history",
                "text": "Open history JSON",
            }
        ]
    }));

    nodes.push(json!({
        "type": "text",
        "muted": true,
        "text": "API keys are stored locally in ~/.config/winc-agent/config.json with private permissions."
    }));
    nodes
}

pub fn render(shared: &Shared, outbox: &Outbox) {
    let (agent, settings) = {
        let Ok(state) = shared.lock() else { return };
        let agent = state.agent_tab.map(|tab| {
            let nodes = if state.inline_settings {
                settings_nodes(&state, true)
            } else {
                chat_nodes(&state)
            };
            (tab, nodes)
        });
        let settings = state
            .settings_tab
            .map(|tab| (tab, settings_nodes(&state, false)));
        (agent, settings)
    };
    let auto_scroll = shared
        .lock()
        .map(|state| state.near_end && !state.inline_settings && state.agent_tab.is_some())
        .unwrap_or(false);
    let agent_tab = shared.lock().ok().and_then(|state| state.agent_tab);
    if let Some((tab, nodes)) = agent {
        outbox.notify(
            "winc/render",
            json!({ "page": "agent", "tab": tab, "nodes": nodes }),
        );
        if auto_scroll {
            if let Some(tab) = agent_tab {
                outbox.request(
                    "winc/reveal",
                    json!({ "page": "agent", "tab": tab, "id": "scroll_end" }),
                );
            }
        }
    }
    if let Some((tab, nodes)) = settings {
        outbox.notify(
            "winc/render",
            json!({ "page": "settings", "tab": tab, "nodes": nodes }),
        );
    }
}

pub fn set_input(shared: &Shared, outbox: &Outbox, page: &str, id: &str, value: &str) {
    let tab = {
        let Ok(state) = shared.lock() else { return };
        state.page_tab(page)
    };
    let Some(tab) = tab else { return };
    outbox.notify(
        "winc/setInput",
        json!({
            "page": page,
            "tab": tab,
            "id": id,
            "value": value,
        }),
    );
}

pub fn focus_prompt(shared: &Shared, outbox: &Outbox) {
    let tab = {
        let Ok(state) = shared.lock() else { return };
        state.agent_tab
    };
    let Some(tab) = tab else { return };
    outbox.request(
        "winc/focus",
        json!({
            "page": "agent",
            "tab": tab,
            "id": "prompt",
        }),
    );
}

pub fn notify(outbox: &Outbox, message: &str, error: bool) {
    let mut params = json!({ "message": message });
    if error {
        params["level"] = json!("error");
    }
    outbox.notify("winc/notify", params);
}
