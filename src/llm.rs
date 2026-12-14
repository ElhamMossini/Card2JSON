//! AI model settings. Business cards are read with an OpenAI-compatible model.
//! The model must be able to read images (photos).
//!
//! .env:
//!   LLM_BASE_URL=https://llm.example.com/v1   (OpenAI-compatible URL, required)
//!   LLM_API_KEY=...                           (model API key, required)
//!   LLM_MODEL=provider/model-name             (model name, required)

use std::sync::OnceLock;
use std::time::Duration;

use crate::agent::{AgentConfig, ConfigError, ResponseFormat};

static MODEL: OnceLock<String> = OnceLock::new();

/// Name of the model in use (e.g. for logs and responses).
pub fn model_id() -> &'static str {
    MODEL.get().map(String::as_str).unwrap_or("model")
}

/// Reads the first non-empty environment variable from the given names.
pub fn env_any(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
}

/// Reads the model settings from .env. If a required value is missing, says which line is missing.
pub fn config_from_env() -> Result<AgentConfig, ConfigError> {
    let api_key = env_any(&["LLM_API_KEY"]).ok_or(ConfigError::Missing("LLM_API_KEY"))?;
    let base_url = env_any(&["LLM_BASE_URL"])
        .ok_or(ConfigError::Missing("LLM_BASE_URL"))?
        .trim_end_matches('/')
        .to_owned();
    let model = env_any(&["LLM_MODEL"]).ok_or(ConfigError::Missing("LLM_MODEL"))?;
    let timeout = env_any(&["LLM_TIMEOUT_SECS"])
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(90);
    let max_retries = env_any(&["LLM_MAX_RETRIES"])
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|n| *n <= 10)
        .unwrap_or(3);
    let _ = MODEL.set(model.clone());
    Ok(AgentConfig {
        api_key,
        base_url,
        model,
        response_format: ResponseFormat::JsonObject,
        timeout: Duration::from_secs(timeout),
        max_retries,
    })
}
