use crate::compact;
use crate::history;
use crate::protocol::Outbox;
use crate::state::{format_tokens, History, Shared};
use crate::ui;

pub const COMMANDS: &[(&str, &str)] = &[
    ("help", "Show available commands"),
    ("compact", "Compact this chat into persistent JSON context"),
    ("model", "List models or switch: /model <name|number>"),
    (
        "provider",
        "List providers or switch: /provider <name|id|number>",
    ),
    (
        "thinking_level",
        "Show or set thinking strength: default|low|medium|high",
    ),
    (
        "permissions",
        "Show or set permission mode: default|edits|commands|yolo",
    ),
    ("yolo", "Enable YOLO mode (auto-approve everything)"),
    ("sessions", "List saved chats"),
    ("session", "Open a saved chat: /session <number>"),
    ("new", "Start a new chat"),
    ("delete", "Delete current chat or /delete <number>"),
    ("usage", "Show accumulated token usage"),
    ("todos", "Show the current todo list with status"),
    ("thinking", "Show thinking detail for the latest response"),
    ("history", "Show the JSON history file path"),
    ("settings", "Open Agent Settings"),
];

pub fn matching(input: &str) -> Vec<(&'static str, &'static str)> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return Vec::new();
    }
    let query = trimmed[1..]
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    COMMANDS
        .iter()
        .copied()
        .filter(|(name, _)| name.contains(&query))
        .collect()
}

fn clear_prompt(shared: &Shared, outbox: &Outbox) {
    if let Ok(mut state) = shared.lock() {
        state.input.clear();
    }
    ui::set_input(shared, outbox, "agent", "prompt", "");
}

fn reply(shared: &Shared, outbox: &Outbox, text: &str) {
    clear_prompt(shared, outbox);
    if let Ok(mut state) = shared.lock() {
        state.history.push(History::Assistant {
            content: text.to_string(),
            tool_calls: Vec::new(),
            gemini_parts: None,
            reasoning: String::new(),
        });
        state.chat_status.clear();
        state.near_end = true;
    }
    history::save_current(shared);
    ui::render(shared, outbox);
    ui::focus_prompt(shared, outbox);
}

fn help_text() -> String {
    let mut lines = vec!["**Agent commands**".to_string(), String::new()];
    for (name, description) in COMMANDS {
        lines.push(format!("- `/{name}` — {description}"));
    }
    lines.join("\n")
}

fn todos_text(shared: &Shared) -> String {
    let todos = shared
        .lock()
        .map(|state| state.todos.clone())
        .unwrap_or_default();
    if todos.is_empty() {
        return "No todos in this chat yet.".to_string();
    }
    let mut lines = vec!["**Todos**".to_string()];
    let done = todos.iter().filter(|todo| todo.status == "done").count();
    lines.push(format!("{} of {} done", done, todos.len()));
    for todo in todos {
        lines.push(format!(
            "- **{}** {} — `{}`",
            todo.id, todo.text, todo.status
        ));
    }
    lines.join("\n")
}

fn thinking_text(shared: &Shared) -> String {
    let reasoning = shared
        .lock()
        .ok()
        .and_then(|state| {
            state.history.iter().rev().find_map(|item| match item {
                History::Assistant { reasoning, .. } if !reasoning.trim().is_empty() => {
                    Some(reasoning.clone())
                }
                _ => None,
            })
        })
        .unwrap_or_default();
    if reasoning.trim().is_empty() {
        "No thinking text is available in this chat yet.".to_string()
    } else {
        format!("**Latest thinking**\n\n{}", reasoning.trim())
    }
}
fn parse_thinking(arg: &str) -> Option<String> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "default" | "off" | "none" => Some(String::new()),
        "low" => Some("low".to_string()),
        "medium" | "med" => Some("medium".to_string()),
        "high" => Some("high".to_string()),
        _ => None,
    }
}

fn permission_from_arg(arg: &str) -> Option<usize> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "default" | "ask" => Some(0),
        "edits" | "edit" => Some(1),
        "commands" | "command" => Some(2),
        "yolo" | "all" | "allow-all" => Some(3),
        _ => None,
    }
}

pub fn handle(shared: &Shared, outbox: &Outbox, prompt: &str) -> bool {
    let trimmed = prompt.trim();
    if !trimmed.starts_with('/') {
        return false;
    }
    let without_slash = &trimmed[1..];
    let (name, args) = match without_slash.split_once(char::is_whitespace) {
        Some((name, args)) => (name.to_ascii_lowercase(), args.trim()),
        None => (without_slash.to_ascii_lowercase(), ""),
    };
    match name.as_str() {
        "help" | "?" => reply(shared, outbox, &help_text()),
        "compact" => {
            clear_prompt(shared, outbox);
            compact::start(shared, outbox, true, args);
        }
        "new" | "clear" | "reset" => {
            if shared.lock().map(|state| state.busy).unwrap_or(false) {
                reply(
                    shared,
                    outbox,
                    "Stop the current agent work before starting a new chat.",
                );
                return true;
            }
            clear_prompt(shared, outbox);
            history::start_new(shared);
            if let Ok(mut state) = shared.lock() {
                state.chat_status.clear();
            }
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "settings" => {
            clear_prompt(shared, outbox);
            if let Ok(mut state) = shared.lock() {
                state.inline_settings = true;
            }
            ui::render(shared, outbox);
        }
        "model" => {
            let (current, models, provider) = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                (state.model(), state.models.clone(), state.provider())
            };
            if args.is_empty() {
                let mut lines = vec![format!(
                    "Provider: **{}**\nCurrent model: **{}**\n",
                    provider.name,
                    if current.is_empty() {
                        "(none)"
                    } else {
                        &current
                    }
                )];
                if models.is_empty() {
                    lines.push(
                        "No models loaded. Select a provider and load models in Agent Settings."
                            .to_string(),
                    );
                } else {
                    lines.push("Models:".to_string());
                    for (index, model) in models.iter().enumerate() {
                        lines.push(format!("{}. `{model}`", index + 1));
                    }
                }
                reply(shared, outbox, &lines.join("\n"));
                return true;
            }
            let chosen = if let Ok(number) = args.parse::<usize>() {
                if number >= 1 && number <= models.len() {
                    Some(models[number - 1].clone())
                } else {
                    None
                }
            } else {
                let needle = args.to_ascii_lowercase();
                models
                    .iter()
                    .find(|model| model.to_ascii_lowercase() == needle)
                    .cloned()
                    .or_else(|| {
                        models
                            .iter()
                            .find(|model| model.to_ascii_lowercase().contains(&needle))
                            .cloned()
                    })
            };
            let Some(chosen) = chosen else {
                reply(shared, outbox, &format!("Model `{args}` is not in the loaded model list. Use `/model` to list models."));
                return true;
            };
            let config = {
                let Ok(mut state) = shared.lock() else {
                    return true;
                };
                state
                    .config
                    .models
                    .insert(provider.id.to_string(), chosen.clone());
                state.settings_status = format!("Model: {chosen}");
                state.config.clone()
            };
            config.save();
            reply(shared, outbox, &format!("Model set to `{chosen}`."));
        }
        "provider" => {
            let (current, providers) = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                (state.provider().id, crate::config::providers(&state.config))
            };
            if args.is_empty() {
                let mut lines = vec!["**Providers**".to_string(), String::new()];
                for (index, provider) in providers.iter().enumerate() {
                    let marker = if provider.id == current {
                        " · current"
                    } else {
                        ""
                    };
                    lines.push(format!(
                        "{}. **{}** (`{}`){}",
                        index + 1,
                        provider.name,
                        provider.id,
                        marker
                    ));
                }
                reply(shared, outbox, &lines.join("\n"));
                return true;
            }
            let needle = args.to_ascii_lowercase();
            let found = if let Ok(number) = args.parse::<usize>() {
                if number >= 1 && number <= providers.len() {
                    Some(number - 1)
                } else {
                    None
                }
            } else {
                providers.iter().position(|provider| {
                    provider.id.eq_ignore_ascii_case(&needle)
                        || provider.name.to_ascii_lowercase() == needle
                        || provider.name.to_ascii_lowercase().contains(&needle)
                })
            };
            let Some(index) = found else {
                reply(
                    shared,
                    outbox,
                    &format!("Unknown provider `{args}`. Use `/provider` to list providers."),
                );
                return true;
            };
            let name = providers[index].name.to_string();
            clear_prompt(shared, outbox);
            crate::change_provider(shared, outbox, index);
            reply(shared, outbox, &format!("Switched provider to **{name}**."));
        }
        "thinking_level" => {
            let (current, _) = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                (state.config.thinking.clone(), ())
            };
            if args.is_empty() {
                let label = if current.is_empty() {
                    "default"
                } else {
                    &current
                };
                reply(shared, outbox, &format!("Thinking strength: **{label}**\nOptions: `default`, `low`, `medium`, `high`."));
                return true;
            }
            let Some(level) = parse_thinking(args) else {
                reply(
                    shared,
                    outbox,
                    "Unknown thinking strength. Use `default`, `low`, `medium`, or `high`.",
                );
                return true;
            };
            let config = {
                let Ok(mut state) = shared.lock() else {
                    return true;
                };
                state.config.thinking = level.clone();
                state.settings_status = if level.is_empty() {
                    "Thinking strength: default".to_string()
                } else {
                    format!("Thinking strength: {level}")
                };
                state.config.clone()
            };
            config.save();
            let label = if level.is_empty() { "default" } else { &level };
            reply(
                shared,
                outbox,
                &format!("Thinking strength set to **{label}**."),
            );
        }
        "permissions" | "permission" => {
            if args.is_empty() {
                let (mode, _) = {
                    let Ok(state) = shared.lock() else {
                        return true;
                    };
                    (state.permission_mode_index(), ())
                };
                let label = [
                    "default",
                    "auto-approve edits",
                    "auto-approve commands",
                    "allow all (YOLO)",
                ][mode.min(3)];
                reply(shared, outbox, &format!("Permission mode: **{label}**\nOptions: `default`, `edits`, `commands`, `yolo`."));
                return true;
            }
            let Some(mode) = permission_from_arg(args) else {
                reply(
                    shared,
                    outbox,
                    "Unknown permission mode. Use `default`, `edits`, `commands`, or `yolo`.",
                );
                return true;
            };
            let config = {
                let Ok(mut state) = shared.lock() else {
                    return true;
                };
                state.config.auto_approve_edits = mode == 1;
                state.config.auto_approve_commands = mode == 2;
                state.config.yolo = mode == 3;
                state.auto_allow_pending();
                state.config.clone()
            };
            config.save();
            let label = ["default", "edits", "commands", "YOLO"][mode];
            reply(
                shared,
                outbox,
                &format!("Permission mode set to **{label}**."),
            );
        }
        "yolo" => {
            let config = {
                let Ok(mut state) = shared.lock() else {
                    return true;
                };
                state.config.yolo = true;
                state.config.auto_approve_edits = false;
                state.config.auto_approve_commands = false;
                state.auto_allow_pending();
                state.config.clone()
            };
            config.save();
            reply(
                shared,
                outbox,
                "**YOLO mode enabled.** All edits and commands will run without approval.",
            );
        }
        "usage" => {
            let (usage, provider, model) = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                (state.usage.clone(), state.provider().name, state.model())
            };
            let text = format!(
                "**Usage for this chat**\n- Input: {} tokens\n- Output: {} tokens\n- Total: {} tokens\n- Provider: {}\n- Model: {}",
                format_tokens(usage.input_tokens),
                format_tokens(usage.output_tokens),
                format_tokens(usage.total_tokens),
                provider,
                if model.is_empty() { "(none)" } else { &model }
            );
            reply(shared, outbox, &text);
        }
        "sessions" => {
            let sessions = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                state.sessions.clone()
            };
            if sessions.is_empty() {
                reply(shared, outbox, "No saved chats yet.");
            } else {
                let mut lines = vec!["**Saved chats**".to_string(), String::new()];
                for (index, session) in sessions.iter().enumerate() {
                    lines.push(format!(
                        "{}. {} ({} messages)",
                        index + 1,
                        session.title,
                        session.message_count
                    ));
                }
                lines.push(String::new());
                lines.push("Use `/session <number>` to open one.".to_string());
                reply(shared, outbox, &lines.join("\n"));
            }
        }
        "session" => {
            if shared.lock().map(|state| state.busy).unwrap_or(false) {
                reply(
                    shared,
                    outbox,
                    "Stop the current agent work before switching chats.",
                );
                return true;
            }
            let sessions = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                state.sessions.clone()
            };
            if args.is_empty() {
                reply(
                    shared,
                    outbox,
                    "Usage: `/session <number>` — list chats with `/sessions`.",
                );
                return true;
            }
            let id = if let Ok(number) = args.parse::<usize>() {
                if number >= 1 && number <= sessions.len() {
                    Some(sessions[number - 1].id.clone())
                } else {
                    None
                }
            } else {
                sessions
                    .iter()
                    .find(|session| session.id == args)
                    .map(|session| session.id.clone())
            };
            let Some(id) = id else {
                reply(
                    shared,
                    outbox,
                    "No matching saved chat. Use `/sessions` to list chats.",
                );
                return true;
            };
            clear_prompt(shared, outbox);
            history::select_session(shared, Some(&id));
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "delete" | "del" => {
            if shared.lock().map(|state| state.busy).unwrap_or(false) {
                reply(
                    shared,
                    outbox,
                    "Stop the current agent work before deleting chats.",
                );
                return true;
            }
            let sessions = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                state.sessions.clone()
            };
            let id = if args.is_empty() {
                let ok = {
                    let Ok(state) = shared.lock() else {
                        return true;
                    };
                    state.session_id.clone()
                };
                ok
            } else if let Ok(number) = args.parse::<usize>() {
                if number >= 1 && number <= sessions.len() {
                    Some(sessions[number - 1].id.clone())
                } else {
                    None
                }
            } else {
                sessions
                    .iter()
                    .find(|session| session.id == args)
                    .map(|session| session.id.clone())
            };
            let Some(id) = id else {
                reply(
                    shared,
                    outbox,
                    "No matching chat to delete. Use `/sessions` to list chats.",
                );
                return true;
            };
            clear_prompt(shared, outbox);
            let removed = history::delete_session(shared, Some(&id));
            if let Ok(mut state) = shared.lock() {
                state.chat_status = if removed {
                    "Chat deleted.".to_string()
                } else {
                    "Chat was not found.".to_string()
                };
            }
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "todos" => {
            if let Ok(mut state) = shared.lock() {
                state.expanded_todos = true;
                state.detail_view = Some("todos".to_string());
            }
            reply(shared, outbox, &todos_text(shared));
        }
        "thinking" => {
            if let Ok(mut state) = shared.lock() {
                state.detail_view = Some("thinking".to_string());
            }
            reply(shared, outbox, &thinking_text(shared));
        }
        "history" => {
            let path = {
                let Ok(state) = shared.lock() else {
                    return true;
                };
                history::display_path(state.workspace.as_deref())
            };
            reply(shared, outbox, &format!("History JSON: `{path}`"));
        }
        _ => reply(
            shared,
            outbox,
            &format!("Unknown command `/{name}`. Use `/help` to see available commands."),
        ),
    }
    true
}
