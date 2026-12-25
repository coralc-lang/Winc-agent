use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    OpenAi,
    Anthropic,
    Gemini,
}

impl Protocol {
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "anthropic" | "messages" => Protocol::Anthropic,
            "gemini" | "google" => Protocol::Gemini,
            _ => Protocol::OpenAi,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProviderDef {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub base_url: String,
    pub needs_key: bool,
    pub default_model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CustomProvider {
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub default_model: String,
}

fn builtin(
    id: &str,
    name: &str,
    protocol: Protocol,
    base_url: &str,
    needs_key: bool,
    default_model: &str,
) -> ProviderDef {
    ProviderDef {
        id: id.to_string(),
        name: name.to_string(),
        protocol,
        base_url: base_url.to_string(),
        needs_key,
        default_model: default_model.to_string(),
    }
}

pub fn builtin_providers() -> Vec<ProviderDef> {
    vec![
        builtin(
            "openai",
            "OpenAI",
            Protocol::OpenAi,
            "https://api.openai.com/v1",
            true,
            "gpt-4.1",
        ),
        builtin(
            "anthropic",
            "Anthropic",
            Protocol::Anthropic,
            "https://api.anthropic.com/v1",
            true,
            "claude-sonnet-4-5",
        ),
        builtin(
            "google",
            "Google Gemini",
            Protocol::Gemini,
            "https://generativelanguage.googleapis.com/v1beta",
            true,
            "gemini-2.5-pro",
        ),
        builtin(
            "deepseek",
            "DeepSeek",
            Protocol::OpenAi,
            "https://api.deepseek.com",
            true,
            "deepseek-chat",
        ),
        builtin(
            "openrouter",
            "OpenRouter",
            Protocol::OpenAi,
            "https://openrouter.ai/api/v1",
            true,
            "",
        ),
        builtin(
            "groq",
            "Groq",
            Protocol::OpenAi,
            "https://api.groq.com/openai/v1",
            true,
            "",
        ),
        builtin(
            "mistral",
            "Mistral",
            Protocol::OpenAi,
            "https://api.mistral.ai/v1",
            true,
            "",
        ),
        builtin(
            "xai",
            "xAI",
            Protocol::OpenAi,
            "https://api.x.ai/v1",
            true,
            "",
        ),
        builtin(
            "together",
            "Together AI",
            Protocol::OpenAi,
            "https://api.together.xyz/v1",
            true,
            "",
        ),
        builtin(
            "fireworks",
            "Fireworks AI",
            Protocol::OpenAi,
            "https://api.fireworks.ai/inference/v1",
            true,
            "",
        ),
        builtin(
            "zai",
            "Z.ai (GLM API)",
            Protocol::OpenAi,
            "https://api.z.ai/api/paas/v4",
            true,
            "glm-5.4",
        ),
        builtin(
            "zaicoding",
            "Z.ai (GLM Coding Plan)",
            Protocol::OpenAi,
            "https://api.z.ai/api/coding/paas/v4",
            true,
            "glm-5.4",
        ),
        builtin(
            "ollama",
            "Ollama (local)",
            Protocol::OpenAi,
            "http://localhost:11434/v1",
            false,
            "",
        ),
        builtin(
            "lmstudio",
            "LM Studio (local)",
            Protocol::OpenAi,
            "http://localhost:1234/v1",
            false,
            "",
        ),
        builtin(
            "custom",
            "Custom (OpenAI-compatible)",
            Protocol::OpenAi,
            "",
            false,
            "",
        ),
    ]
}

pub fn providers(config: &Config) -> Vec<ProviderDef> {
    let mut list = builtin_providers();
    for (id, custom) in &config.custom_providers {
        list.push(ProviderDef {
            id: id.clone(),
            name: custom.name.clone(),
            protocol: Protocol::from_name(&custom.protocol),
            base_url: custom.base_url.clone(),
            needs_key: false,
            default_model: custom.default_model.clone(),
        });
    }
    list
}

pub fn provider(config: &Config, id: &str) -> ProviderDef {
    providers(config)
        .into_iter()
        .find(|provider| provider.id == id)
        .unwrap_or_else(|| builtin_providers().remove(0))
}

fn default_provider() -> String {
    "openai".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub custom_base_url: String,
    #[serde(default)]
    pub models: BTreeMap<String, String>,
    #[serde(default)]
    pub api_keys: BTreeMap<String, String>,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub auto_approve_edits: bool,
    #[serde(default)]
    pub auto_approve_commands: bool,
    #[serde(default)]
    pub yolo: bool,
    #[serde(default = "default_max_iterations")]
    pub max_iterations: usize,
    #[serde(default = "default_chat_font_size")]
    pub chat_font_size: u32,
    #[serde(default)]
    pub history_in_workspace: bool,
    #[serde(default = "default_compact_every")]
    pub compact_every: usize,
    #[serde(default = "default_compact_after_tokens")]
    pub compact_after_tokens: u64,
    #[serde(default)]
    pub custom_providers: BTreeMap<String, CustomProvider>,
}

fn default_compact_after_tokens() -> u64 {
    100_000
}

fn default_compact_every() -> usize {
    40
}

fn default_max_iterations() -> usize {
    64
}

fn default_chat_font_size() -> u32 {
    14
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            custom_base_url: String::new(),
            models: BTreeMap::new(),
            api_keys: BTreeMap::new(),
            thinking: String::new(),
            auto_approve_edits: false,
            auto_approve_commands: false,
            yolo: false,
            max_iterations: default_max_iterations(),
            chat_font_size: default_chat_font_size(),
            history_in_workspace: false,
            compact_every: default_compact_every(),
            compact_after_tokens: default_compact_after_tokens(),
            custom_providers: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn base_url(&self, def: &ProviderDef) -> String {
        let raw = if def.id == "custom" {
            self.custom_base_url.trim()
        } else {
            def.base_url.as_str()
        };
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            String::new()
        } else if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("https://{trimmed}")
        }
    }

    pub fn model_for(&self, def: &ProviderDef) -> String {
        self.models
            .get(&def.id)
            .cloned()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| def.default_model.clone())
    }

    pub fn max_iterations(&self) -> usize {
        self.max_iterations.clamp(1, 500)
    }

    pub fn chat_font_size(&self) -> u32 {
        self.chat_font_size.clamp(9, 24)
    }

    pub fn api_key_for(&self, def: &ProviderDef) -> String {
        self.api_keys.get(&def.id).cloned().unwrap_or_default()
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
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
        return PathBuf::from(home).join(".config").join("winc-agent");
    }
    PathBuf::from(".winc-agent")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

impl Config {
    pub fn load() -> Self {
        let path = config_file();
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<Config>(&text).unwrap_or_default(),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) {
        let dir = config_dir();
        let _ = fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        let path = config_file();
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, text.as_bytes()).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
                }
                let _ = fs::rename(&tmp, &path);
            }
        }
    }
}
