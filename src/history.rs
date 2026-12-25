use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::state::{AppState, History, SessionInfo, Shared, Usage};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SavedSession {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub messages: Vec<History>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacted_context: Option<String>,
    #[serde(default)]
    pub compacted_until: usize,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub file_changes: Vec<crate::state::FileChange>,
    #[serde(default)]
    pub todos: Vec<crate::state::TodoItem>,
    #[serde(default)]
    pub change_counter: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SavedWorkspace {
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub current: Vec<History>,
    #[serde(default)]
    pub sessions: Vec<SavedSession>,
}

fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("winc-agent");
        }
    }
    if cfg!(windows) {
        if let Some(dir) = std::env::var_os("APPDATA") {
            return PathBuf::from(dir).join("winc-agent");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if cfg!(target_os = "macos") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("winc-agent");
        }
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("winc-agent");
    }
    PathBuf::from(".winc-agent")
}

fn history_dir() -> PathBuf {
    data_dir().join("history")
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn workspace_label(workspace: Option<&Path>) -> String {
    workspace
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "(no workspace)".to_string())
}

fn file_with_flag(workspace: Option<&Path>, in_workspace: bool) -> PathBuf {
    if in_workspace {
        if let Some(root) = workspace {
            return root.join(".wincagent").join("history.json");
        }
    }
    let label = workspace_label(workspace);
    let name = workspace
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace");
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    history_dir().join(format!("{safe}-{:016x}.json", fnv1a(label.as_bytes())))
}

pub fn history_file(workspace: Option<&Path>) -> PathBuf {
    file_with_flag(workspace, Config::load().history_in_workspace)
}

pub fn display_path(workspace: Option<&Path>) -> String {
    history_file(workspace).display().to_string()
}

fn timestamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    millis.to_string()
}

fn stamp_value(s: &str) -> u64 {
    s.parse::<u64>().unwrap_or(0)
}

fn session_id_for(stamp: &str) -> String {
    format!("session-{stamp}")
}

fn title_from(messages: &[History]) -> String {
    for message in messages {
        let History::User { content } = message else {
            continue;
        };
        let line = content
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        let mut title = String::new();
        for (i, c) in line.chars().enumerate() {
            if i >= 54 {
                title.push('…');
                break;
            }
            title.push(c);
        }
        if !title.is_empty() {
            return title;
        }
    }
    "Saved chat".to_string()
}

fn summaries(saved: &SavedWorkspace) -> Vec<SessionInfo> {
    let mut sessions: Vec<&SavedSession> = saved.sessions.iter().collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(stamp_value(&session.updated_at)));
    sessions
        .into_iter()
        .map(|session| SessionInfo {
            id: session.id.clone(),
            title: if session.title.is_empty() {
                title_from(&session.messages)
            } else {
                session.title.clone()
            },
            updated_at: session.updated_at.clone(),
            message_count: session.messages.len(),
        })
        .collect()
}

fn load_raw(path: &Path, workspace: Option<&Path>) -> SavedWorkspace {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<SavedWorkspace>(&text).ok())
        .unwrap_or_else(|| SavedWorkspace {
            workspace: workspace_label(workspace),
            updated_at: String::new(),
            current: Vec::new(),
            sessions: Vec::new(),
        })
}

fn load_file(workspace: Option<&Path>) -> SavedWorkspace {
    let path = history_file(workspace);
    let mut saved = load_raw(&path, workspace);
    if !saved.current.is_empty() {
        let stamp = if saved.updated_at.is_empty() {
            timestamp()
        } else {
            saved.updated_at.clone()
        };
        let legacy = std::mem::take(&mut saved.current);
        saved.sessions.push(SavedSession {
            id: session_id_for(&stamp),
            title: title_from(&legacy),
            updated_at: stamp,
            messages: legacy,
            compacted_context: None,
            compacted_until: 0,
            usage: Usage::default(),
            file_changes: Vec::new(),
            todos: Vec::new(),
            change_counter: 0,
        });
        write_file(workspace, &saved);
    }
    saved
}

fn write_file(workspace: Option<&Path>, saved: &SavedWorkspace) {
    let path = history_file(workspace);
    let Some(dir) = path.parent() else { return };
    let _ = fs::create_dir_all(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let local_dir = dir == history_dir();
        if local_dir {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    if let Ok(text) = serde_json::to_string_pretty(saved) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, text.as_bytes()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if dir == history_dir() {
                    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
                }
            }
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn list_sessions(workspace: Option<&Path>) -> Vec<SessionInfo> {
    summaries(&load_file(workspace))
}

pub fn load_session(workspace: Option<&Path>, id: &str) -> Option<SavedSession> {
    let saved = load_file(workspace);
    saved.sessions.into_iter().find(|session| session.id == id)
}

pub fn load_into_state(state: &mut AppState) {
    state.history.clear();
    state.session_id = None;
    state.compacted_context = None;
    state.compacted_until = 0;
    state.usage = Usage::default();
    state.last_context_tokens = 0;
    state.file_changes.clear();
    state.todos.clear();
    state.change_counter = 0;
    state.expanded_change = None;
    state.expanded_thinking = None;
    state.expanded_todos = false;
    state.detail_view = None;
    crate::changes::collapse(&mut state.file_changes);
    state.sessions = list_sessions(state.workspace.as_deref());
}

pub fn refresh_sessions(shared: &Shared) {
    let workspace = {
        let Ok(state) = shared.lock() else { return };
        state.workspace.clone()
    };
    let sessions = list_sessions(workspace.as_deref());
    if let Ok(mut state) = shared.lock() {
        state.sessions = sessions;
    }
}

pub fn start_new(shared: &Shared) {
    if let Ok(mut state) = shared.lock() {
        state.history.clear();
        state.session_id = None;
        state.compacted_context = None;
        state.compacted_until = 0;
        state.usage = Usage::default();
        state.last_context_tokens = 0;
        state.file_changes.clear();
        state.todos.clear();
        state.change_counter = 0;
        state.expanded_change = None;
        state.expanded_thinking = None;
        state.expanded_todos = false;
        state.detail_view = None;
        state.pending = None;
        state.near_end = true;
    }
}

pub fn select_session(shared: &Shared, id: Option<&str>) {
    let workspace = {
        let Ok(state) = shared.lock() else { return };
        state.workspace.clone()
    };
    let Some(id) = id else {
        start_new(shared);
        return;
    };
    let Some(session) = load_session(workspace.as_deref(), id) else {
        return;
    };
    if let Ok(mut state) = shared.lock() {
        state.history = session.messages;
        state.session_id = Some(id.to_string());
        state.compacted_context = session.compacted_context;
        state.compacted_until = session.compacted_until.min(state.history.len());
        state.usage = session.usage;
        state.last_context_tokens = 0;
        state.file_changes = session.file_changes;
        state.todos = session.todos;
        state.change_counter = session.change_counter;
        state.expanded_change = None;
        state.expanded_thinking = None;
        state.expanded_todos = false;
        state.detail_view = None;
        crate::changes::collapse(&mut state.file_changes);
        state.pending = None;
        state.chat_status.clear();
        state.near_end = true;
        state.sessions = list_sessions(workspace.as_deref());
    }
}

pub fn save_current(shared: &Shared) {
    let (
        workspace,
        history,
        active,
        compacted_context,
        compacted_until,
        usage,
        file_changes,
        todos,
        change_counter,
    ) = {
        let Ok(state) = shared.lock() else { return };
        (
            state.workspace.clone(),
            state.history.clone(),
            state.session_id.clone(),
            state.compacted_context.clone(),
            state.compacted_until,
            state.usage.clone(),
            {
                let mut changes = state.file_changes.clone();
                crate::changes::collapse(&mut changes);
                changes
            },
            state.todos.clone(),
            state.change_counter,
        )
    };
    if history.is_empty() && active.is_none() {
        return;
    }
    let mut saved = load_file(workspace.as_deref());
    saved.workspace = workspace_label(workspace.as_deref());
    let stamp = timestamp();
    saved.updated_at = stamp.clone();
    let id = active.unwrap_or_else(|| session_id_for(&stamp));
    let title = title_from(&history);
    if let Some(session) = saved.sessions.iter_mut().find(|session| session.id == id) {
        session.title = title;
        session.updated_at = stamp;
        session.messages = history;
        session.compacted_context = compacted_context;
        session.compacted_until = compacted_until;
        session.usage = usage;
        session.file_changes = file_changes;
        session.todos = todos;
        session.change_counter = change_counter;
    } else {
        saved.sessions.push(SavedSession {
            id: id.clone(),
            title,
            updated_at: stamp,
            messages: history,
            compacted_context,
            compacted_until,
            usage,
            file_changes,
            todos,
            change_counter,
        });
    }
    write_file(workspace.as_deref(), &saved);
    let summaries = summaries(&saved);
    if let Ok(mut state) = shared.lock() {
        if state.session_id.is_none() {
            state.session_id = Some(id);
        }
        state.sessions = summaries;
    }
}

pub fn migrate_storage(shared: &Shared, old_in_workspace: bool, new_in_workspace: bool) {
    if old_in_workspace == new_in_workspace {
        return;
    }
    let workspace = {
        let Ok(state) = shared.lock() else { return };
        state.workspace.clone()
    };
    let old_path = file_with_flag(workspace.as_deref(), old_in_workspace);
    let new_path = file_with_flag(workspace.as_deref(), new_in_workspace);
    if old_path != new_path && old_path.is_file() && !new_path.exists() {
        if let Some(dir) = new_path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::copy(&old_path, &new_path);
    }
    refresh_sessions(shared);
}

pub fn compaction_file(workspace: Option<&Path>) -> PathBuf {
    if Config::load().history_in_workspace {
        if let Some(root) = workspace {
            return root.join(".wincagent").join("compaction.json");
        }
    }
    let label = workspace_label(workspace);
    let name = workspace
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace");
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_dir()
        .join("compactions")
        .join(format!("{safe}-{:016x}.json", fnv1a(label.as_bytes())))
}

pub fn compaction_display_path(workspace: Option<&Path>) -> String {
    compaction_file(workspace).display().to_string()
}

pub fn save_compaction(
    workspace: Option<&Path>,
    value: &serde_json::Value,
    model: &str,
    instructions: &str,
) -> Result<PathBuf, String> {
    let path = compaction_file(workspace);
    let mut object = match value {
        serde_json::Value::Object(map) => map.clone(),
        other => {
            let mut map = serde_json::Map::new();
            map.insert("summary".to_string(), other.clone());
            map
        }
    };
    object.insert(
        "workspace".to_string(),
        serde_json::Value::String(workspace_label(workspace)),
    );
    object.insert(
        "updated_at".to_string(),
        serde_json::Value::String(timestamp()),
    );
    object.insert(
        "model".to_string(),
        serde_json::Value::String(model.to_string()),
    );
    if !instructions.trim().is_empty() {
        object.insert(
            "instructions".to_string(),
            serde_json::Value::String(instructions.trim().to_string()),
        );
    }
    let root = serde_json::Value::Object(object);
    let Some(dir) = path.parent() else {
        return Err("invalid compaction path".to_string());
    };
    fs::create_dir_all(dir).map_err(|e| format!("cannot create compaction folder: {e}"))?;
    let text = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("cannot serialize compaction: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("cannot write compaction: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if dir == data_dir().join("compactions") {
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
    }
    fs::rename(&tmp, &path).map_err(|e| format!("cannot save compaction: {e}"))?;
    Ok(path)
}

pub fn model_history(state: &AppState) -> Vec<History> {
    let mut out = Vec::new();
    if let Some(context) = &state.compacted_context {
        out.push(History::User {
            content: format!("Compacted context from earlier conversation (JSON):\n{context}"),
        });
        out.push(History::Assistant {
            content: "Understood. Continue from the compacted context and current tasks."
                .to_string(),
            tool_calls: Vec::new(),
            gemini_parts: None,
            reasoning: String::new(),
        });
    }
    let start = state.compacted_until.min(state.history.len());
    out.extend(state.history[start..].to_vec());
    out
}

pub fn delete_session(shared: &Shared, id: Option<&str>) -> bool {
    let (workspace, active) = {
        let Ok(state) = shared.lock() else {
            return false;
        };
        (state.workspace.clone(), state.session_id.clone())
    };
    let target = id.map(str::to_string).or(active.clone());
    let Some(target) = target else { return false };
    let mut saved = load_file(workspace.as_deref());
    let before = saved.sessions.len();
    saved.sessions.retain(|session| session.id != target);
    let removed = saved.sessions.len() != before;
    if removed {
        saved.updated_at = timestamp();
        write_file(workspace.as_deref(), &saved);
    }
    if active.as_deref() == Some(target.as_str()) {
        if let Ok(mut state) = shared.lock() {
            state.history.clear();
            state.session_id = None;
            state.compacted_context = None;
            state.compacted_until = 0;
            state.usage = Usage::default();
            state.last_context_tokens = 0;
            state.pending = None;
            state.todos.clear();
            state.near_end = true;
            state.sessions = list_sessions(workspace.as_deref());
        }
        return true;
    }
    if removed {
        refresh_sessions(shared);
    }
    removed
}
