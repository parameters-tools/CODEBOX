use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderPreset {
    SarvamAi,
    OpenAi,
    Groq,
    OpenRouter,
    Ollama,
    Custom,
}

pub const ALL_PRESETS: &[ProviderPreset] = &[
    ProviderPreset::SarvamAi,
    ProviderPreset::OpenAi,
    ProviderPreset::Groq,
    ProviderPreset::OpenRouter,
    ProviderPreset::Ollama,
    ProviderPreset::Custom,
];

impl ProviderPreset {
    pub fn id(self) -> &'static str {
        match self {
            ProviderPreset::SarvamAi => "sarvam-ai",
            ProviderPreset::OpenAi => "openai",
            ProviderPreset::Groq => "groq",
            ProviderPreset::OpenRouter => "openrouter",
            ProviderPreset::Ollama => "ollama",
            ProviderPreset::Custom => "custom",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProviderPreset::SarvamAi => "Sarvam AI",
            ProviderPreset::OpenAi => "OpenAI",
            ProviderPreset::Groq => "Groq",
            ProviderPreset::OpenRouter => "OpenRouter",
            ProviderPreset::Ollama => "Ollama (Local)",
            ProviderPreset::Custom => "Custom OpenAI-Compatible",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderPreset::SarvamAi => "https://api.sarvam.ai/v2/chat/completions",
            ProviderPreset::OpenAi => "https://api.openai.com/v1/chat/completions",
            ProviderPreset::Groq => "https://api.groq.com/openai/v1/chat/completions",
            ProviderPreset::OpenRouter => "https://openrouter.ai/api/v1/chat/completions",
            ProviderPreset::Ollama => "http://127.0.0.1:11434",
            ProviderPreset::Custom => "https://api.openai.com/v1/chat/completions",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            ProviderPreset::SarvamAi => "deepseekv4.1-flash-1017",
            ProviderPreset::OpenAi => "gpt-4o-mini",
            ProviderPreset::Groq => "llama-3.3-70b-versatile",
            ProviderPreset::OpenRouter => "openai/gpt-4o-mini",
            ProviderPreset::Ollama => "gemma4:31b-cloud",
            ProviderPreset::Custom => "gpt-4o-mini",
        }
    }

    pub fn needs_key(self) -> bool {
        self != ProviderPreset::Ollama
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedConfig {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

pub fn config_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config/codebox/config.json")
}

pub fn load_saved_config() -> Option<SavedConfig> {
    let path = config_path();
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_config(cfg: &SavedConfig) -> Result<PathBuf, String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Create config dir failed: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Serialize config failed: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("Write config failed: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }

    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_valid_defaults() {
        for p in ALL_PRESETS {
            assert!(!p.default_base_url().is_empty());
            assert!(!p.default_model().is_empty());
        }
        assert!(!ProviderPreset::Ollama.needs_key());
        assert!(ProviderPreset::SarvamAi.needs_key());
    }
}
