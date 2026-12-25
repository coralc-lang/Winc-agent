use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::config::{Config, ProviderDef};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub updated_at: String,
    pub message_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: usize,
    pub old_len: usize,
    pub new_lines: Vec<String>,
    pub accepted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileChange {
    pub id: String,
    pub rel: String,
    pub path: PathBuf,
    pub old: String,
    pub hunks: Vec<Hunk>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoItem {
    pub id: String,
    pub text: String,
    pub status: String,
}

impl Default for TodoItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            text: String::new(),
            status: "pending".to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum History {
    User {
        content: String,
    },
    Assistant {
        content: String,
        tool_calls: Vec<ToolCall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gemini_parts: Option<Vec<serde_json::Value>>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reasoning: String,
    },
    Tool {
        id: String,
        name: String,
        content: String,
        summary: String,
        diff: Option<String>,
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
}

#[derive(Clone)]
pub struct PendingPermission {
    pub description: String,
    pub detail: Option<String>,
    pub is_diff: bool,
    pub category: String,
    pub allow_label: Option<String>,
    pub deny_label: Option<String>,
    pub reply: Sender<bool>,
}

#[derive(Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Default)]
struct CancelInner {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut child) = self.inner.child.lock() {
            if let Some(child) = child.as_mut() {
                let _ = child.kill();
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    pub fn set_child(&self, mut child: Child) {
        if self.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        if let Ok(mut slot) = self.inner.child.lock() {
            if self.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            *slot = Some(child);
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn take_child(&self) -> Option<Child> {
        self.inner
            .child
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }
}

pub struct AppState {
    pub workspace: Option<PathBuf>,
    pub remote_workspace: bool,
    pub agent_tab: Option<u64>,
    pub settings_tab: Option<u64>,
    pub config: Config,
    pub models: Vec<String>,
    pub models_generation: u64,
    pub api_key_input: String,
    pub custom_base_url_input: String,
    pub input: String,
    pub history: Vec<History>,
    pub session_id: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub file_changes: Vec<FileChange>,
    pub todos: Vec<TodoItem>,
    pub change_counter: u64,
    pub expanded_change: Option<String>,
    pub expanded_thinking: Option<String>,
    pub expanded_todos: bool,
    pub detail_view: Option<String>,
    pub compacted_context: Option<String>,
    pub compacted_until: usize,
    pub usage: Usage,
    pub last_context_tokens: u64,
    pub compact_tokens_input: String,
    pub chat_font_size_input: String,
    pub new_provider_name: String,
    pub new_provider_url: String,
    pub new_provider_protocol: usize,
    pub new_provider_model: String,
    pub pending: Option<PendingPermission>,
    pub settings_status: String,
    pub chat_status: String,
    pub inline_settings: bool,
    pub sessions_open: bool,
    pub scroll_lock_until: std::time::Instant,
    pub near_end: bool,
    pub busy: bool,
    pub cancel: Option<CancelToken>,
    pub initialized: bool,
}

impl AppState {
    pub fn new() -> Self {
        let config = Config::load();
        let custom_base_url_input = config.custom_base_url.clone();
        let compact_tokens_input = config.compact_after_tokens.to_string();
        let chat_font_size_input = config.chat_font_size().to_string();
        Self {
            workspace: None,
            remote_workspace: false,
            agent_tab: None,
            settings_tab: None,
            config,
            models: Vec::new(),
            models_generation: 0,
            api_key_input: String::new(),
            custom_base_url_input,
            input: String::new(),
            history: Vec::new(),
            session_id: None,
            sessions: Vec::new(),
            file_changes: Vec::new(),
            todos: Vec::new(),
            change_counter: 0,
            expanded_change: None,
            expanded_thinking: None,
            expanded_todos: false,
            detail_view: None,
            compacted_context: None,
            compacted_until: 0,
            usage: Usage::default(),
            last_context_tokens: 0,
            compact_tokens_input,
            chat_font_size_input,
            new_provider_name: String::new(),
            new_provider_url: String::new(),
            new_provider_protocol: 0,
            new_provider_model: String::new(),
            pending: None,
            settings_status: String::new(),
            chat_status: String::new(),
            inline_settings: false,
            sessions_open: false,
            near_end: true,
            scroll_lock_until: std::time::Instant::now(),
            busy: false,
            cancel: None,
            initialized: false,
        }
    }

    pub fn provider(&self) -> ProviderDef {
        crate::config::provider(&self.config, &self.config.provider)
    }

    pub fn provider_index(&self) -> usize {
        crate::config::providers(&self.config)
            .iter()
            .position(|p| p.id == self.config.provider)
            .unwrap_or(0)
    }

    pub fn model(&self) -> String {
        let def = self.provider();
        self.config.model_for(&def)
    }

    pub fn model_index(&self) -> usize {
        let current = self.model();
        self.models.iter().position(|m| *m == current).unwrap_or(0)
    }

    pub fn compact_interval_index(&self) -> usize {
        match self.config.compact_every {
            0 => 0,
            10 => 1,
            20 => 2,
            40 => 3,
            80 => 4,
            _ => 3,
        }
    }

    pub fn permission_mode_index(&self) -> usize {
        if self.config.yolo || (self.config.auto_approve_edits && self.config.auto_approve_commands)
        {
            3
        } else if self.config.auto_approve_edits {
            1
        } else if self.config.auto_approve_commands {
            2
        } else {
            0
        }
    }

    pub fn thinking_index(&self) -> usize {
        match self.config.thinking.as_str() {
            "low" => 1,
            "medium" => 2,
            "high" => 3,
            _ => 0,
        }
    }

    pub fn auto_allow_pending(&mut self) {
        let allow = self.pending.as_ref().is_some_and(|pending| {
            pending.category != "iterations"
                && (self.config.yolo
                    || (pending.category == "edits" && self.config.auto_approve_edits)
                    || (pending.category == "commands" && self.config.auto_approve_commands))
        });
        if allow {
            if let Some(pending) = self.pending.take() {
                let _ = pending.reply.send(true);
            }
        }
    }

    pub fn page_tab(&self, page: &str) -> Option<u64> {
        match page {
            "agent" => self.agent_tab,
            "settings" => self.settings_tab,
            _ => None,
        }
    }
    pub fn apply_todos(&mut self, mut todos: Vec<TodoItem>) {
        let mut counter = 0usize;
        for todo in &mut todos {
            counter += 1;
            if todo.id.trim().is_empty() {
                todo.id = format!("todo-{counter}");
            }
            let status = todo.status.trim().to_ascii_lowercase();
            todo.status = match status.as_str() {
                "done" | "completed" | "complete" | "finished" => "done".to_string(),
                "active" | "doing" | "in_progress" | "in-progress" | "started" => {
                    "in_progress".to_string()
                }
                "blocked" | "blocking" => "blocked".to_string(),
                "cancelled" | "canceled" | "abandoned" => "cancelled".to_string(),
                _ => "pending".to_string(),
            };
            todo.text = todo.text.trim().to_string();
        }
        self.todos = todos
            .into_iter()
            .filter(|todo| !todo.text.is_empty())
            .collect();
    }
}

pub type Shared = Arc<Mutex<AppState>>;

pub fn format_tokens(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}
