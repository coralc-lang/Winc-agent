mod agent;
mod changes;
mod commands;
mod compact;
mod config;
mod history;
mod protocol;
mod providers;
mod state;
mod tools;
mod ui;

use std::fs;
use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

use crate::protocol::{read_message, Outbox};
use crate::state::{AppState, History, Shared};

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

fn clipboard(outbox: &Outbox, text: &str) {
    outbox.notify("winc/setClipboard", json!({ "text": text }));
    outbox.notify(
        "winc/notify",
        json!({ "message": "Copied response as Markdown." }),
    );
}

fn save_config(shared: &Shared) {
    let config = {
        let Ok(state) = shared.lock() else { return };
        state.config.clone()
    };
    config.save();
}

pub(crate) fn trigger_fetch_models(shared: &Shared, outbox: &Outbox) {
    let (def, base_url, api_key, generation) = {
        let Ok(mut state) = shared.lock() else { return };
        let def = state.provider();
        let base_url = state.config.base_url(&def);
        let api_key = state.config.api_key_for(&def);
        if def.id == "custom" && base_url.is_empty() {
            state.settings_status = "Enter the custom Base URL, then press Use URL.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        if def.needs_key && api_key.trim().is_empty() {
            state.models.clear();
            state.settings_status =
                format!("Enter an API key for {}, then press Save key.", def.name);
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        state.models_generation = state.models_generation.wrapping_add(1);
        let generation = state.models_generation;
        state.settings_status = format!("Loading models from {}…", def.name);
        drop(state);
        ui::render(shared, outbox);
        (def, base_url, api_key, generation)
    };
    let shared = shared.clone();
    let outbox = outbox.clone();
    thread::spawn(move || {
        let result = providers::fetch_models(&def, &base_url, &api_key);
        let mut save = false;
        {
            let Ok(mut state) = shared.lock() else { return };
            if state.models_generation != generation || state.config.provider != def.id {
                return;
            }
            match result {
                Ok(models) => {
                    let saved = state
                        .config
                        .models
                        .get(&def.id)
                        .cloned()
                        .unwrap_or_default();
                    let selected = if !saved.is_empty() && models.contains(&saved) {
                        saved
                    } else if !def.default_model.is_empty()
                        && models.iter().any(|m| m == &def.default_model)
                    {
                        def.default_model.to_string()
                    } else {
                        models[0].clone()
                    };
                    state.models = models;
                    state.config.models.insert(def.id.to_string(), selected);
                    state.settings_status =
                        format!("Loaded {} models from {}.", state.models.len(), def.name);
                    save = true;
                }
                Err(error) => {
                    let mut fallback = providers::fallback_models(&def);
                    if fallback.is_empty()
                        && def.id.starts_with("custom-")
                        && !def.default_model.trim().is_empty()
                    {
                        fallback = vec![def.default_model.clone()];
                    }
                    if fallback.is_empty() {
                        state.models.clear();
                        state.settings_status =
                            format!("Could not load models: {}", clip_chars(&error, 300));
                    } else {
                        let saved = state
                            .config
                            .models
                            .get(&def.id)
                            .cloned()
                            .unwrap_or_default();
                        let selected = if !saved.is_empty() && fallback.contains(&saved) {
                            saved
                        } else if fallback.iter().any(|m| m == &def.default_model) {
                            def.default_model.to_string()
                        } else {
                            fallback[0].clone()
                        };
                        state.models = fallback;
                        state.config.models.insert(def.id.to_string(), selected);
                        state.settings_status = format!(
                            "Using built-in {} model list (provider /models unavailable: {}).",
                            def.name,
                            clip_chars(&error, 180)
                        );
                        save = true;
                    }
                }
            }
        }
        if save {
            save_config(&shared);
        }
        ui::render(&shared, &outbox);
    });
}

pub(crate) fn change_provider(shared: &Shared, outbox: &Outbox, index: usize) {
    let (def, key, custom_base, custom_url) = {
        let Ok(mut state) = shared.lock() else { return };
        let Some(def) = crate::config::providers(&state.config).get(index).cloned() else {
            return;
        };
        state.config.provider = def.id.clone();
        state.models.clear();
        state.api_key_input.clear();
        state.custom_base_url_input = state.config.custom_base_url.clone();
        state.settings_status = format!("{} selected.", def.name);
        let values = (
            state.config.api_key_for(&def),
            def.id == "custom",
            state.config.base_url(&def),
        );
        let config = state.config.clone();
        let stored_url = state.custom_base_url_input.clone();
        drop(state);
        config.save();
        (
            def,
            values.0,
            values.1,
            if values.1 { stored_url } else { values.2 },
        )
    };
    ui::set_input(shared, outbox, "settings", "api_key", "");
    if custom_base {
        ui::set_input(shared, outbox, "settings", "custom_base_url", &custom_url);
    }
    ui::render(shared, outbox);
    if def.needs_key && key.trim().is_empty() {
        if let Ok(mut state) = shared.lock() {
            state.settings_status = format!(
                "Enter an API key for {}, then press Save key to load models.",
                def.name
            );
        }
        ui::render(shared, outbox);
    } else if custom_base && custom_url.is_empty() {
        if let Ok(mut state) = shared.lock() {
            state.settings_status = "Enter the custom Base URL, then press Use URL.".to_string();
        }
        ui::render(shared, outbox);
    } else {
        trigger_fetch_models(shared, outbox);
    }
}

fn change_model(shared: &Shared, outbox: &Outbox, index: usize) {
    {
        let Ok(mut state) = shared.lock() else { return };
        let Some(model) = state.models.get(index).cloned() else {
            return;
        };
        let id = state.config.provider.clone();
        state.config.models.insert(id, model.clone());
        state.settings_status = format!("Model: {model}");
    }
    save_config(shared);
    ui::render(shared, outbox);
}

fn save_api_key(shared: &Shared, outbox: &Outbox, submitted: Option<&str>) {
    let def = {
        let Ok(mut state) = shared.lock() else { return };
        if let Some(value) = submitted {
            state.api_key_input = value.to_string();
        }
        let key = state.api_key_input.trim().to_string();
        if key.is_empty() {
            state.settings_status = "Enter an API key first.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        let def = state.provider();
        state.config.api_keys.insert(def.id.to_string(), key);
        state.api_key_input.clear();
        if def.id == "custom" {
            let url = state.custom_base_url_input.trim().to_string();
            if !url.is_empty() {
                state.config.custom_base_url = url;
            }
        }
        let config = state.config.clone();
        drop(state);
        config.save();
        ui::set_input(shared, outbox, "settings", "api_key", "");
        ui::render(shared, outbox);
        def
    };
    if def.id == "custom"
        && shared
            .lock()
            .map(|s| s.config.base_url(&def).is_empty())
            .unwrap_or(true)
    {
        if let Ok(mut state) = shared.lock() {
            state.settings_status =
                "API key saved. Enter the custom Base URL, then press Use URL.".to_string();
        }
        ui::render(shared, outbox);
        return;
    }
    trigger_fetch_models(shared, outbox);
}

fn apply_custom_url(shared: &Shared, outbox: &Outbox, submitted: Option<&str>) {
    let should_fetch = {
        let Ok(mut state) = shared.lock() else { return };
        if state.config.provider != "custom" {
            return;
        }
        if let Some(value) = submitted {
            state.custom_base_url_input = value.to_string();
        }
        let url = state.custom_base_url_input.trim().to_string();
        if url.is_empty() {
            state.settings_status = "Enter a Base URL.".to_string();
            drop(state);
            ui::render(shared, outbox);
            return;
        }
        state.config.custom_base_url = url;
        let config = state.config.clone();
        drop(state);
        config.save();
        ui::render(shared, outbox);
        true
    };
    if should_fetch {
        trigger_fetch_models(shared, outbox);
    }
}

fn handle_click(shared: &Shared, outbox: &Outbox, id: &str) {
    if id == "close_detail" {
        {
            let Ok(mut state) = shared.lock() else { return };
            state.detail_view = None;
        }
        ui::render(shared, outbox);
        return;
    }
    if id == "show_todos" || id == "show_todos_button" || id == "todos" {
        {
            let Ok(mut state) = shared.lock() else { return };
            state.expanded_todos = true;
            state.detail_view = Some("todos".to_string());
        }
        ui::render(shared, outbox);
        return;
    }
    if id == "hide_todos" {
        {
            let Ok(mut state) = shared.lock() else { return };
            state.expanded_todos = false;
        }
        ui::render(shared, outbox);
        return;
    }
    if let Some(target) = id.strip_prefix("toggle_thinking_") {
        {
            let Ok(mut state) = shared.lock() else { return };
            state.expanded_thinking = if state.expanded_thinking.as_deref() == Some(target) {
                None
            } else {
                Some(target.to_string())
            };
        }
        ui::render(shared, outbox);
        return;
    }
    if let Some(index) = id.strip_prefix("copy_markdown_") {
        if let Ok(index) = index.parse::<usize>() {
            let text = shared
                .lock()
                .ok()
                .and_then(|state| match state.history.get(index) {
                    Some(History::Assistant { content, .. }) => Some(content.clone()),
                    _ => None,
                });
            if let Some(text) = text {
                clipboard(outbox, &text);
            }
        }
        return;
    }
    if id == "change_keep_all" {
        changes::resolve_all(shared, outbox, true);
        return;
    }
    if id == "change_undo_all" {
        changes::resolve_all(shared, outbox, false);
        return;
    }
    if let Some(change_id) = id.strip_prefix("change_expand_") {
        {
            let Ok(mut state) = shared.lock() else { return };
            if state.expanded_change.as_deref() == Some(change_id) {
                state.expanded_change = None;
            } else {
                state.expanded_change = Some(change_id.to_string());
            }
        }
        ui::render(shared, outbox);
        return;
    }
    if let Some(change_id) = id.strip_prefix("open_change_diff_") {
        changes::open_change(shared, outbox, change_id);
        return;
    }
    if let Some(rest) = id.strip_prefix("change_accept_all_") {
        changes::resolve_change(shared, outbox, rest, true);
        return;
    }
    if let Some(rest) = id.strip_prefix("change_reject_all_") {
        changes::resolve_change(shared, outbox, rest, false);
        return;
    }
    if let Some(rest) = id.strip_prefix("change_accept_") {
        if let Some((change_id, index)) = rest.rsplit_once('_') {
            if let Ok(index) = index.parse::<usize>() {
                changes::set_hunk(shared, outbox, change_id, index, true);
            }
        }
        return;
    }
    if let Some(rest) = id.strip_prefix("change_reject_") {
        if let Some((change_id, index)) = rest.rsplit_once('_') {
            if let Ok(index) = index.parse::<usize>() {
                changes::set_hunk(shared, outbox, change_id, index, false);
            }
        }
        return;
    }
    if let Some(index) = id.strip_prefix("session_open_") {
        if let Ok(index) = index.parse::<usize>() {
            let (busy, id) = {
                let Ok(state) = shared.lock() else { return };
                (
                    state.busy,
                    state.sessions.get(index).map(|session| session.id.clone()),
                )
            };
            if busy {
                return;
            }
            if let Some(id) = id {
                history::select_session(shared, Some(&id));
                if let Ok(mut state) = shared.lock() {
                    state.sessions_open = false;
                    state.near_end = true;
                    state.scroll_lock_until =
                        std::time::Instant::now() + std::time::Duration::from_millis(700);
                }
                ui::render(shared, outbox);
                ui::focus_prompt(shared, outbox);
                let shared = shared.clone();
                let outbox = outbox.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_millis(180));
                    if let Ok(mut state) = shared.lock() {
                        state.near_end = true;
                    }
                    ui::render(&shared, &outbox);
                });
            }
        }
        return;
    }
    if let Some(index) = id.strip_prefix("session_delete_") {
        if let Ok(index) = index.parse::<usize>() {
            let (busy, id) = {
                let Ok(state) = shared.lock() else { return };
                (
                    state.busy,
                    state.sessions.get(index).map(|session| session.id.clone()),
                )
            };
            if busy {
                return;
            }
            if let Some(id) = id {
                history::delete_session(shared, Some(&id));
                ui::render(shared, outbox);
            }
        }
        return;
    }
    if let Some(index) = id.strip_prefix("remove_provider_") {
        if let Ok(index) = index.parse::<usize>() {
            let (removed_current, removed_id, config) = {
                let Ok(mut state) = shared.lock() else { return };
                let id = state.config.custom_providers.keys().nth(index).cloned();
                let Some(id) = id else { return };
                state.config.custom_providers.remove(&id);
                if state.config.provider == id {
                    state.config.provider = "openai".to_string();
                    state.models.clear();
                    state.api_key_input.clear();
                    state.settings_status = format!("Removed provider {id}; switched to OpenAI.");
                } else {
                    state.settings_status = format!("Removed provider {id}.");
                }
                let current = state.config.provider == "openai";
                let cfg = state.config.clone();
                drop(state);
                cfg.save();
                (current, id, cfg)
            };
            let _ = (removed_current, removed_id, config);
            ui::render(shared, outbox);
        }
        return;
    }
    if let Some(name) = id.strip_prefix("slash_") {
        if commands::COMMANDS
            .iter()
            .any(|(command, _)| *command == name)
        {
            let value = format!("/{name} ");
            {
                let Ok(mut state) = shared.lock() else { return };
                state.input = value.clone();
            }
            ui::set_input(shared, outbox, "agent", "prompt", &value);
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        return;
    }
    match id {
        "send" => agent::submit_prompt(shared, outbox, None),
        "new_chat" | "new_chat_list" | "new_chat_composer" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                if state.busy {
                    return;
                }
                state.chat_status.clear();
                state.near_end = true;
                state.sessions_open = false;
            }
            history::start_new(shared);
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "toggle_sessions" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                state.sessions_open = !state.sessions_open;
                state.sessions = history::list_sessions(state.workspace.as_deref());
            }
            ui::render(shared, outbox);
        }
        "close_sessions" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                state.sessions_open = false;
            }
            ui::render(shared, outbox);
        }
        "open_history" => {
            history::save_current(shared);
            let path = {
                let Ok(state) = shared.lock() else { return };
                history::display_path(state.workspace.as_deref())
            };
            outbox.notify("winc/openFile", json!({ "path": path, "view": "text" }));
        }
        "delete_chat" => {
            let id = {
                let Ok(state) = shared.lock() else { return };
                if state.busy {
                    return;
                }
                state.session_id.clone()
            };
            if let Some(id) = id {
                history::delete_session(shared, Some(&id));
            }
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "add_provider" => {
            let (id, name, should_fetch) = {
                let Ok(mut state) = shared.lock() else { return };
                let name = state.new_provider_name.trim().to_string();
                let url = state.new_provider_url.trim().to_string();
                let default_model = state.new_provider_model.trim().to_string();
                if name.is_empty() || url.is_empty() {
                    state.settings_status = "Enter a provider name and Base URL first.".to_string();
                    drop(state);
                    ui::render(shared, outbox);
                    return;
                }
                let mut slug = String::new();
                for c in name.chars() {
                    if c.is_ascii_alphanumeric() {
                        slug.push(c.to_ascii_lowercase());
                    } else if !slug.ends_with('-') && !slug.is_empty() {
                        slug.push('-');
                    }
                }
                let slug = slug.trim_matches('-').to_string();
                let base_id = if slug.is_empty() {
                    "provider".to_string()
                } else {
                    format!("custom-{slug}")
                };
                let mut id = base_id.clone();
                let mut count = 2;
                while state.config.custom_providers.contains_key(&id)
                    || crate::config::builtin_providers()
                        .iter()
                        .any(|p| p.id == id)
                {
                    id = format!("{base_id}-{count}");
                    count += 1;
                }
                let protocol = match state.new_provider_protocol {
                    1 => "anthropic".to_string(),
                    2 => "gemini".to_string(),
                    _ => "openai".to_string(),
                };
                state.config.custom_providers.insert(
                    id.clone(),
                    crate::config::CustomProvider {
                        name: name.clone(),
                        base_url: url.clone(),
                        protocol,
                        default_model,
                    },
                );
                state.config.provider = id.clone();
                state.models.clear();
                state.api_key_input.clear();
                state.new_provider_name.clear();
                state.new_provider_url.clear();
                state.new_provider_model.clear();
                state.new_provider_protocol = 0;
                state.settings_status = format!("Added provider {name}.");
                let cfg = state.config.clone();
                drop(state);
                cfg.save();
                (id, name, true)
            };
            let _ = (id, name);
            ui::set_input(shared, outbox, "settings", "new_provider_name", "");
            ui::set_input(shared, outbox, "settings", "new_provider_url", "");
            ui::set_input(shared, outbox, "settings", "new_provider_model", "");
            ui::render(shared, outbox);
            if should_fetch {
                trigger_fetch_models(shared, outbox);
            }
        }
        "open_compaction" => {
            let path = {
                let Ok(state) = shared.lock() else { return };
                history::compaction_display_path(state.workspace.as_deref())
            };
            outbox.notify("winc/openFile", json!({ "path": path, "view": "text" }));
        }
        "open_settings" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                if state.settings_status.trim().is_empty() {
                    let def = state.provider();
                    let key = state.config.api_key_for(&def);
                    if def.needs_key && key.trim().is_empty() {
                        state.settings_status =
                            format!("Enter an API key for {}, then press Save key.", def.name);
                    }
                }
                state.inline_settings = true;
            }
            ui::render(shared, outbox);
        }
        "close_settings" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                state.inline_settings = false;
            }
            ui::render(shared, outbox);
            ui::focus_prompt(shared, outbox);
        }
        "stop" => {
            {
                let Ok(mut state) = shared.lock() else { return };
                if let Some(cancel) = state.cancel.take() {
                    cancel.cancel();
                }
                if let Some(pending) = state.pending.take() {
                    let _ = pending.reply.send(false);
                }
                state.chat_status = "Stopping…".to_string();
            }
            ui::render(shared, outbox);
        }
        "save_key" => save_api_key(shared, outbox, None),
        "refresh_models" => {
            let is_custom = shared
                .lock()
                .map(|state| {
                    state.config.provider == "custom"
                        && !state.custom_base_url_input.trim().is_empty()
                })
                .unwrap_or(false);
            if is_custom {
                apply_custom_url(shared, outbox, None);
            } else {
                trigger_fetch_models(shared, outbox);
            }
        }
        "apply_url" => apply_custom_url(shared, outbox, None),
        "perm_allow" | "perm_deny" => {
            let allow = id == "perm_allow";
            {
                let Ok(mut state) = shared.lock() else { return };
                if let Some(pending) = state.pending.take() {
                    let _ = pending.reply.send(allow);
                }
            }
            ui::render(shared, outbox);
        }
        _ => {}
    }
}

fn handle_change(shared: &Shared, outbox: &Outbox, id: &str, value: &Value) {
    match id {
        "provider" => {
            if let Some(index) = value.as_u64() {
                change_provider(shared, outbox, index as usize);
            }
        }
        "model" => {
            if let Some(index) = value.as_u64() {
                change_model(shared, outbox, index as usize);
            }
        }
        "thinking" => {
            if let Some(index) = value.as_u64() {
                let levels = ["", "low", "medium", "high"];
                if let Some(level) = levels.get(index as usize) {
                    {
                        let Ok(mut state) = shared.lock() else { return };
                        state.config.thinking = level.to_string();
                        state.settings_status = if level.is_empty() {
                            "Thinking strength: default".to_string()
                        } else {
                            format!("Thinking strength: {level}")
                        };
                    }
                    save_config(shared);
                    ui::render(shared, outbox);
                }
            }
        }
        "session" => {
            if let Some(index) = value.as_u64() {
                let index = index as usize;
                let id = {
                    let Ok(state) = shared.lock() else { return };
                    if state.busy {
                        return;
                    }
                    if index == 0 {
                        None
                    } else {
                        state
                            .sessions
                            .get(index - 1)
                            .map(|session| session.id.clone())
                    }
                };
                if index == 0 || id.is_some() {
                    history::select_session(shared, id.as_deref());
                    ui::render(shared, outbox);
                    ui::focus_prompt(shared, outbox);
                }
            }
        }
        "new_provider_protocol" => {
            if let Some(index) = value.as_u64() {
                let index = index.min(2) as usize;
                {
                    let Ok(mut state) = shared.lock() else { return };
                    state.new_provider_protocol = index;
                }
                ui::render(shared, outbox);
            }
        }
        "compact_every" => {
            if let Some(index) = value.as_u64() {
                let every = match index as usize {
                    0 => 0,
                    1 => 10,
                    2 => 20,
                    3 => 40,
                    4 => 80,
                    _ => 40,
                };
                {
                    let Ok(mut state) = shared.lock() else { return };
                    state.config.compact_every = every;
                    state.settings_status = if every == 0 {
                        "Auto-compact: off".to_string()
                    } else {
                        format!("Auto-compact: every {every} messages")
                    };
                }
                save_config(shared);
                ui::render(shared, outbox);
            }
        }
        "history_location" => {
            if let Some(index) = value.as_u64() {
                let new_in_workspace = index == 1;
                let old_in_workspace = {
                    let Ok(mut state) = shared.lock() else { return };
                    let old = state.config.history_in_workspace;
                    state.config.history_in_workspace = new_in_workspace;
                    state.settings_status = if new_in_workspace {
                        "History: workspace .wincagent/history.json".to_string()
                    } else {
                        "History: local app data".to_string()
                    };
                    old
                };
                save_config(shared);
                history::migrate_storage(shared, old_in_workspace, new_in_workspace);
                ui::render(shared, outbox);
            }
        }
        "permission_mode" => {
            if let Some(index) = value.as_u64() {
                let mode = index as usize;
                {
                    let Ok(mut state) = shared.lock() else { return };
                    if mode > 3 {
                        return;
                    }
                    state.config.auto_approve_edits = mode == 1;
                    state.config.auto_approve_commands = mode == 2;
                    state.config.yolo = mode == 3;
                    state.auto_allow_pending();
                    state.settings_status = match mode {
                        1 => "Permission mode: auto-approve edits".to_string(),
                        2 => "Permission mode: auto-approve commands".to_string(),
                        3 => "Permission mode: allow all (YOLO)".to_string(),
                        _ => "Permission mode: default".to_string(),
                    };
                }
                save_config(shared);
                ui::render(shared, outbox);
            }
        }
        "auto_approve_edits" | "auto_approve_commands" | "yolo" => {
            if let Some(on) = value.as_bool() {
                {
                    let Ok(mut state) = shared.lock() else { return };
                    let label = match id {
                        "auto_approve_edits" => {
                            state.config.auto_approve_edits = on;
                            "Auto-approve file edits"
                        }
                        "auto_approve_commands" => {
                            state.config.auto_approve_commands = on;
                            "Auto-approve commands"
                        }
                        _ => {
                            state.config.yolo = on;
                            "YOLO mode"
                        }
                    };
                    state.settings_status = format!("{label}: {}", if on { "on" } else { "off" });
                    state.auto_allow_pending();
                }
                save_config(shared);
                ui::render(shared, outbox);
            }
        }
        _ => {}
    }
}

fn set_workspace(state: &mut AppState, workspace: &Value) {
    if let Some(path) = workspace.get("path").and_then(Value::as_str) {
        let path = PathBuf::from(path);
        let path = fs::canonicalize(&path).unwrap_or(path);
        state.workspace = Some(path);
        state.remote_workspace = false;
    } else if workspace
        .get("remote")
        .is_some_and(|remote| !remote.is_null())
    {
        state.workspace = None;
        state.remote_workspace = true;
    }
    history::load_into_state(state);
}

fn diff_request_id(params: &Value) -> Option<String> {
    for key in ["id", "changeId", "change_id", "diffId", "diff_id"] {
        if let Some(value) = params.get(key).and_then(Value::as_str) {
            if !value.trim().is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn diff_request_text(params: &Value) -> Option<String> {
    for key in ["text", "content", "value", "newText", "new_text"] {
        if let Some(value) = params.get(key).and_then(Value::as_str) {
            return Some(value.to_string());
        }
    }
    if let Some(right) = params.get("right") {
        if let Some(value) = right.as_str() {
            return Some(value.to_string());
        }
        if let Some(value) = right.get("text").and_then(Value::as_str) {
            return Some(value.to_string());
        }
    }
    None
}

fn params_path(params: &Value) -> Option<PathBuf> {
    params
        .get("path")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
}

fn read_file_via_winc(
    reader: &mut BufReader<io::Stdin>,
    outbox: &Outbox,
    path: &std::path::Path,
) -> Option<String> {
    let id = outbox.request(
        "winc/readFile",
        json!({ "path": path.to_string_lossy(), "unsaved": true }),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let message = match read_message(reader) {
            Ok(Some(message)) => message,
            _ => return None,
        };
        if message.get("id") == Some(&json!(id)) {
            return message
                .get("result")
                .and_then(|result| result.get("text"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        if message.get("method").and_then(Value::as_str) == Some("winc/exit") {
            return None;
        }
    }
    None
}

fn find_change_id_for_path(shared: &Shared, path: &std::path::Path) -> Option<String> {
    let state = shared.lock().ok()?;
    state
        .file_changes
        .iter()
        .find(|change| change.path == path)
        .map(|change| change.id.clone())
}

fn main() {
    let outbox = Outbox::start();
    let shared: Shared = Arc::new(Mutex::new(AppState::new()));
    let mut reader = BufReader::new(io::stdin());
    loop {
        let message = match read_message(&mut reader) {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(_) => break,
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = message.get("id").cloned() {
            if method == "winc/save" || method == "winc/revert" {
                let path = params_path(&params);
                let change_id = diff_request_id(&params).or_else(|| {
                    path.as_deref()
                        .and_then(|path| find_change_id_for_path(&shared, path))
                });
                let result = if method == "winc/save" {
                    let text = diff_request_text(&params).or_else(|| {
                        path.as_deref()
                            .and_then(|path| read_file_via_winc(&mut reader, &outbox, path))
                    });
                    match (path.as_deref(), text.as_deref()) {
                        (Some(path), Some(text)) => changes::apply_saved_text(
                            &shared,
                            &outbox,
                            change_id.as_deref(),
                            path,
                            text,
                        ),
                        _ => Err("save request has no file path or text".to_string()),
                    }
                } else {
                    match path.as_deref() {
                        Some(path) => changes::revert_path(&shared, &outbox, path),
                        None => Err("revert request has no file path".to_string()),
                    }
                };
                match result {
                    Ok(()) => outbox.respond(id, json!({})),
                    Err(error) => outbox.respond_error(id, -32007, &error),
                }
            } else {
                outbox.respond_error(id, -32601, "Method not found");
            }
            continue;
        }
        match method {
            "winc/initialize" => {
                if let Ok(mut state) = shared.lock() {
                    if let Some(workspace) = params.get("workspace") {
                        set_workspace(&mut state, workspace);
                    }
                    state.initialized = true;
                }
            }
            "winc/workspaceChanged" => {
                if let Some(workspace) = params.get("workspace") {
                    if let Ok(mut state) = shared.lock() {
                        set_workspace(&mut state, workspace);
                    }
                    ui::render(&shared, &outbox);
                }
            }
            "winc/pageOpened" => {
                let page = params.get("page").and_then(Value::as_str).unwrap_or("");
                let tab = params.get("tab").and_then(Value::as_u64);
                if page == "agent" || page == "settings" {
                    let needs_instruction = {
                        let Ok(mut state) = shared.lock() else {
                            continue;
                        };
                        match page {
                            "agent" => {
                                state.agent_tab = tab;
                                state.near_end = true;
                                state.scroll_lock_until = std::time::Instant::now()
                                    + std::time::Duration::from_millis(700);
                            }
                            "settings" => state.settings_tab = tab,
                            _ => {}
                        }
                        let def = state.provider();
                        let key = state.config.api_key_for(&def);
                        let base = state.config.base_url(&def);
                        if def.needs_key && key.trim().is_empty() {
                            state.settings_status =
                                format!("Enter an API key for {}, then press Save key.", def.name);
                            false
                        } else if def.id == "custom" && base.is_empty() {
                            state.settings_status =
                                "Enter the custom Base URL, then press Use URL.".to_string();
                            false
                        } else {
                            state.models.is_empty()
                        }
                    };
                    ui::render(&shared, &outbox);
                    let inline = shared.lock().map(|s| s.inline_settings).unwrap_or(false);
                    if page == "agent" && !inline {
                        ui::focus_prompt(&shared, &outbox);
                    }
                    if needs_instruction {
                        trigger_fetch_models(&shared, &outbox);
                    }
                }
            }
            "winc/pageClosed" => {
                let page = params.get("page").and_then(Value::as_str).unwrap_or("");
                {
                    let Ok(mut state) = shared.lock() else {
                        continue;
                    };
                    match page {
                        "agent" => {
                            state.agent_tab = None;
                            if let Some(cancel) = state.cancel.take() {
                                cancel.cancel();
                            }
                            if let Some(pending) = state.pending.take() {
                                let _ = pending.reply.send(false);
                            }
                        }
                        "settings" => state.settings_tab = None,
                        _ => {}
                    }
                }
            }
            "winc/scrolled" => {
                if params.get("page").and_then(Value::as_str) == Some("agent") {
                    if let Ok(mut state) = shared.lock() {
                        if std::time::Instant::now() >= state.scroll_lock_until {
                            state.near_end = params
                                .get("nearEnd")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                        }
                    }
                }
            }
            "winc/input" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                let value = params.get("value").and_then(Value::as_str).unwrap_or("");
                let mut render_suggestions = false;
                if let Ok(mut state) = shared.lock() {
                    match id {
                        "prompt" => {
                            let was_slash = state.input.starts_with('/');
                            state.input = value.to_string();
                            render_suggestions = was_slash || state.input.starts_with('/');
                        }
                        "api_key" => state.api_key_input = value.to_string(),
                        "custom_base_url" => state.custom_base_url_input = value.to_string(),
                        "compact_tokens" => state.compact_tokens_input = value.to_string(),
                        "chat_font_size" => state.chat_font_size_input = value.to_string(),
                        "new_provider_name" => state.new_provider_name = value.to_string(),
                        "new_provider_url" => state.new_provider_url = value.to_string(),
                        "new_provider_model" => state.new_provider_model = value.to_string(),
                        _ => {}
                    }
                }
                if render_suggestions {
                    ui::render(&shared, &outbox);
                }
            }
            "winc/submit" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                let value = params.get("value").and_then(Value::as_str).unwrap_or("");
                match id {
                    "prompt" => agent::submit_prompt(&shared, &outbox, Some(value)),
                    "api_key" => save_api_key(&shared, &outbox, Some(value)),
                    "custom_base_url" => apply_custom_url(&shared, &outbox, Some(value)),
                    "compact_tokens" => {
                        let parsed = value.trim().replace(['_', ','], "").parse::<u64>().ok();
                        if let Some(tokens) = parsed {
                            let normalized = tokens.to_string();
                            let config = {
                                let Ok(mut state) = shared.lock() else { return };
                                state.config.compact_after_tokens = tokens;
                                state.compact_tokens_input = normalized;
                                state.settings_status = if tokens == 0 {
                                    "Auto-compact token threshold: off".to_string()
                                } else {
                                    format!("Auto-compact token threshold: {tokens} tokens")
                                };
                                state.config.clone()
                            };
                            config.save();
                            ui::render(&shared, &outbox);
                        } else {
                            if let Ok(mut state) = shared.lock() {
                                state.settings_status =
                                    "Enter a whole number of tokens (0 disables).".to_string();
                            }
                            ui::render(&shared, &outbox);
                        }
                    }
                    "max_iterations" => {
                        let parsed = value.trim().replace(['_', ','], "").parse::<usize>().ok();
                        if let Some(limit) = parsed {
                            let limit = limit.clamp(1, 500);
                            let config = {
                                let Ok(mut state) = shared.lock() else { return };
                                state.config.max_iterations = limit;
                                state.settings_status =
                                    format!("Tool iteration limit: {limit} rounds");
                                state.config.clone()
                            };
                            config.save();
                            ui::render(&shared, &outbox);
                        } else {
                            if let Ok(mut state) = shared.lock() {
                                state.settings_status =
                                    "Enter a whole number from 1 to 500.".to_string();
                            }
                            ui::render(&shared, &outbox);
                        }
                    }
                    "chat_font_size" => {
                        let parsed = value.trim().replace(['_', ','], "").parse::<u32>().ok();
                        if let Some(size) = parsed {
                            let size = size.clamp(9, 24);
                            let normalized = size.to_string();
                            let config = {
                                let Ok(mut state) = shared.lock() else { return };
                                state.config.chat_font_size = size;
                                state.chat_font_size_input = normalized;
                                state.settings_status = format!("Agent panel font size: {size}px");
                                state.config.clone()
                            };
                            config.save();
                            ui::render(&shared, &outbox);
                        } else {
                            if let Ok(mut state) = shared.lock() {
                                state.settings_status =
                                    "Enter a whole number from 9 to 24.".to_string();
                            }
                            ui::render(&shared, &outbox);
                        }
                    }
                    _ => {}
                }
            }
            "winc/change" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                if let Some(value) = params.get("value") {
                    handle_change(&shared, &outbox, id, value);
                }
            }
            "winc/click" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                handle_click(&shared, &outbox, id);
            }
            "winc/exit" => break,
            _ => {}
        }
    }
}
