//! Configuration schema

use serde::{Deserialize, Serialize};

/// Supported model providers
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ModelProvider {
    #[default]
    Anthropic,
    OpenAI,
    Ollama,
}

impl ModelProvider {
    #[allow(dead_code)]
    pub fn display_name(&self) -> &'static str {
        match self {
            ModelProvider::Anthropic => "Anthropic",
            ModelProvider::OpenAI => "OpenAI",
            ModelProvider::Ollama => "Ollama",
        }
    }
}

/// Model configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    /// Model provider
    #[serde(default)]
    pub provider: ModelProvider,

    /// Model name
    #[serde(default)]
    pub name: String,

    /// API key (for cloud providers)
    #[serde(default, alias = "apiKey")]
    pub api_key: Option<String>,

    /// API base URL
    #[serde(default, alias = "baseUrl")]
    pub base_url: Option<String>,

    /// Max tokens for response
    #[serde(default = "default_max_tokens", alias = "maxTokens")]
    pub max_tokens: u32,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            provider: ModelProvider::Anthropic,
            name: default_model(),
            api_key: None,
            base_url: Some(default_api_base()),
            max_tokens: default_max_tokens(),
        }
    }
}

fn default_max_tokens() -> u32 {
    1024
}

/// Main configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    /// Gateway configuration
    #[serde(default)]
    pub gateway: GatewayConfig,

    /// Agent configuration
    #[serde(default)]
    pub agent: AgentConfig,

    /// Tools configuration
    #[serde(default)]
    pub tools: ToolsConfig,

    /// Models configuration (for multi-model support)
    #[serde(default)]
    pub models: Vec<ModelConfig>,

    /// Retry configuration for API calls
    #[serde(default)]
    pub retry: RetryConfig,

    /// Hot reload configuration
    #[serde(default, alias = "hotReload")]
    pub hot_reload: HotReloadConfig,

    /// Persistence configuration
    #[serde(default)]
    pub persistence: PersistenceConfig,

    /// Graceful shutdown configuration
    #[serde(default)]
    pub shutdown: ShutdownConfig,

    /// IM channel adapters (webhook, dingtalk, qq, lark, wechat)
    #[serde(default)]
    pub channels: crate::channels::ChannelsConfig,
}

/// Persistence configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistenceConfig {
    /// Enable SQLite persistence for session history
    #[serde(default)]
    pub enabled: bool,

    /// Database file path (relative to data_dir or absolute)
    #[serde(default = "default_persistence_path")]
    pub path: String,

    /// Custom skills file path (relative to data_dir or absolute)
    /// Set to empty string to disable skills persistence
    #[serde(default = "default_skills_path", alias = "skillsPath")]
    pub skills_path: String,
}

impl Default for PersistenceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: default_persistence_path(),
            skills_path: default_skills_path(),
        }
    }
}

fn default_persistence_path() -> String {
    "tinyclaw.db".to_string()
}

fn default_skills_path() -> String {
    "skills.json".to_string()
}

/// Graceful shutdown configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShutdownConfig {
    /// Timeout for draining active connections (seconds)
    #[serde(default = "default_shutdown_timeout_secs", alias = "timeoutSecs")]
    pub timeout_secs: u64,
}

impl Default for ShutdownConfig {
    fn default() -> Self {
        Self { timeout_secs: 30 }
    }
}

fn default_shutdown_timeout_secs() -> u64 {
    30
}

/// Gateway configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayConfig {
    /// Bind address (e.g., "127.0.0.1:18789")
    #[serde(default = "default_bind_address")]
    pub bind: String,

    /// Enable verbose logging
    #[serde(default)]
    pub verbose: bool,

    /// Data directory
    #[serde(default, alias = "dataDir")]
    pub data_dir: Option<String>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            bind: default_bind_address(),
            verbose: false,
            data_dir: None,
        }
    }
}

fn default_bind_address() -> String {
    "127.0.0.1:18789".to_string()
}

/// Agent configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Default model to use
    #[serde(default = "default_model")]
    pub model: String,

    /// Model provider
    #[serde(default)]
    pub provider: Option<ModelProvider>,

    /// Provider family name (deepseek, glm, qwen, moonshot, ...). When set,
    /// this takes precedence over the legacy `provider` enum and lets any
    /// OpenAI-compatible family from the registry be selected.
    #[serde(default, alias = "providerFamily")]
    pub provider_family: Option<String>,

    /// Model API key
    #[serde(default, alias = "apiKey")]
    pub api_key: Option<String>,

    /// Model API base URL
    #[serde(default = "default_api_base", alias = "apiBase")]
    pub api_base: String,

    /// Workspace directory
    #[serde(default)]
    pub workspace: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: default_model(),
            provider: None,
            provider_family: None,
            api_key: None,
            api_base: default_api_base(),
            workspace: None,
        }
    }
}

fn default_model() -> String {
    "anthropic/claude-sonnet-4-20250514".to_string()
}

fn default_api_base() -> String {
    "https://api.anthropic.com".to_string()
}

/// Tools configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsConfig {
    /// Enable exec tool
    #[serde(default = "default_true", alias = "execEnabled")]
    pub exec_enabled: bool,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self { exec_enabled: default_true() }
    }
}

fn default_true() -> bool {
    true
}

/// Retry configuration for API calls
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryConfig {
    /// Maximum number of retries
    #[serde(default = "default_max_retries", alias = "maxRetries")]
    pub max_retries: u32,

    /// Initial delay in milliseconds
    #[serde(default = "default_initial_delay_ms", alias = "initialDelayMs")]
    pub initial_delay_ms: u64,

    /// Maximum delay in milliseconds
    #[serde(default = "default_max_delay_ms", alias = "maxDelayMs")]
    pub max_delay_ms: u64,

    /// Enable exponential backoff
    #[serde(default = "default_true", alias = "exponentialBackoff")]
    pub exponential_backoff: bool,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_delay_ms: 1000,
            max_delay_ms: 30000,
            exponential_backoff: true,
        }
    }
}

fn default_max_retries() -> u32 {
    3
}

fn default_initial_delay_ms() -> u64 {
    1000
}

fn default_max_delay_ms() -> u64 {
    30000
}

/// Hot reload configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotReloadConfig {
    /// Enable config hot reload on file change
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Config file path to watch (default: ~/.config/tiny_claw/config.json)
    #[serde(default, alias = "watchPath")]
    pub watch_path: Option<String>,

    /// Poll interval in milliseconds (for file system events)
    #[serde(default = "default_poll_interval_ms", alias = "pollIntervalMs")]
    pub poll_interval_ms: u64,
}

impl Default for HotReloadConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            watch_path: None,
            poll_interval_ms: 5000,
        }
    }
}

fn default_poll_interval_ms() -> u64 {
    5000
}

/// Load configuration from file (supports both JSON and YAML formats)
pub fn load_config(path: &std::path::Path) -> anyhow::Result<Config> {
    let content = std::fs::read_to_string(path)?;

    // Detect format by file extension
    let mut config: Config = match path.extension().and_then(|e| e.to_str()) {
        Some("yaml") | Some("yml") => {
            // YAML format
            serde_yaml::from_str(&content)
                .map_err(|e| anyhow::anyhow!("YAML parse error: {}", e))?
        }
        Some("json") | None => {
            // JSON format (default) or no extension
            serde_json::from_str(&content)
                .map_err(|e| anyhow::anyhow!("JSON parse error: {}", e))?
        }
        Some(ext) => {
            return Err(anyhow::anyhow!(
                "Unsupported config file extension: .{} (supported: .json, .yaml, .yml)",
                ext
            ));
        }
    };

    // Repair a mis-pasted api_base (e.g. two URLs concatenated). Doing this at
    // load time keeps every consumer — HTTP status, chat, model fetch — clean.
    config.agent.api_base = crate::agent::provider::sanitize_base_url(&config.agent.api_base);
    for m in config.models.iter_mut() {
        if let Some(base) = m.base_url.clone() {
            let cleaned = crate::agent::provider::sanitize_base_url(&base);
            if !cleaned.is_empty() {
                m.base_url = Some(cleaned);
            }
        }
    }

    Ok(config)
}

/// Parse configuration from string (supports both JSON and YAML)
///
/// # Arguments
/// * `content` - The configuration string
/// * `format` - Either "json" or "yaml"
#[allow(dead_code)]
pub fn parse_config(content: &str, format: &str) -> anyhow::Result<Config> {
    match format.to_lowercase().as_str() {
        "yaml" | "yml" => {
            serde_yaml::from_str(content).map_err(|e| anyhow::anyhow!("YAML parse error: {}", e))
        }
        _ => {
            // Default to JSON for any other format
            serde_json::from_str(content).map_err(|e| anyhow::anyhow!("JSON parse error: {}", e))
        }
    }
}

/// Serialize configuration to string (supports both JSON and YAML)
#[allow(dead_code)]
pub fn serialize_config(config: &Config, format: &str) -> anyhow::Result<String> {
    match format.to_lowercase().as_str() {
        "yaml" | "yml" => serde_yaml::to_string(config)
            .map_err(|e| anyhow::anyhow!("YAML serialize error: {}", e)),
        _ => {
            // Default to JSON for any other format
            serde_json::to_string_pretty(config)
                .map_err(|e| anyhow::anyhow!("JSON serialize error: {}", e))
        }
    }
}

/// Get default config path
pub fn default_config_path() -> Option<std::path::PathBuf> {
    // Explicit override (used by the fnOS lifecycle) wins over XDG lookup.
    if let Ok(p) = std::env::var("TINYCLAW_CONFIG") {
        if !p.trim().is_empty() {
            return Some(std::path::PathBuf::from(p));
        }
    }
    dirs::config_dir().map(|p| p.join("tiny_claw").join("config.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_provider_family_field() {
        let json = r#"{"model":"deepseek-chat","providerFamily":"deepseek","apiKey":"sk-x","apiBase":"https://api.deepseek.com/v1"}"#;
        let cfg: AgentConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.provider_family.as_deref(), Some("deepseek"));
        assert_eq!(cfg.model, "deepseek-chat");
        assert_eq!(cfg.api_key.as_deref(), Some("sk-x"));
    }

    #[test]
    fn test_example_config_camel_case() {
        let json = std::fs::read_to_string("examples/config.json").unwrap();
        let cfg: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg.gateway.data_dir, None);
        assert_eq!(cfg.agent.api_key.as_deref(), Some("your-api-key-here"));
        assert_eq!(cfg.agent.api_base, "https://api.anthropic.com");
        assert!(cfg.tools.exec_enabled);
    }

    #[test]
    fn test_model_provider_display_name() {
        assert_eq!(ModelProvider::Anthropic.display_name(), "Anthropic");
        assert_eq!(ModelProvider::OpenAI.display_name(), "OpenAI");
        assert_eq!(ModelProvider::Ollama.display_name(), "Ollama");
    }

    #[test]
    fn test_model_provider_default() {
        let provider = ModelProvider::default();
        assert_eq!(provider, ModelProvider::Anthropic);
    }

    #[test]
    fn test_model_config_default() {
        let config = ModelConfig::default();
        assert_eq!(config.provider, ModelProvider::Anthropic);
        assert!(config.api_key.is_none());
        assert_eq!(config.max_tokens, 1024);
    }

    #[test]
    fn test_model_config_serialization() {
        let config = ModelConfig {
            provider: ModelProvider::OpenAI,
            name: "gpt-4".to_string(),
            api_key: Some("sk-test".to_string()),
            base_url: None,
            max_tokens: 2048,
        };

        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("openai"));
        assert!(json.contains("gpt-4"));
    }

    #[test]
    fn test_model_config_deserialization() {
        let json =
            r#"{"provider": "openai", "name": "gpt-4", "api_key": "sk-test", "max_tokens": 2048}"#;
        let config: ModelConfig = serde_json::from_str(json).unwrap();

        assert_eq!(config.provider, ModelProvider::OpenAI);
        assert_eq!(config.name, "gpt-4");
        assert_eq!(config.api_key, Some("sk-test".to_string()));
    }

    #[test]
    fn test_agent_config_default() {
        let config = AgentConfig::default();
        assert!(config.api_key.is_none());
        assert_eq!(config.model, "anthropic/claude-sonnet-4-20250514");
    }

    #[test]
    fn test_gateway_config_default() {
        let config = GatewayConfig::default();
        assert!(config.bind.contains("0.0.0.0"));
        assert!(!config.verbose);
    }

    #[test]
    fn test_tools_config_default() {
        let config = ToolsConfig { exec_enabled: true };
        assert!(config.exec_enabled);
    }

    #[test]
    fn test_ratelimit_config_default() {
        use crate::ratelimit::limiter::RateLimitConfig;
        let config = RateLimitConfig::default();
        assert_eq!(config.max_requests, 60);
    }

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert!(config.agent.api_key.is_none());
    }

    #[test]
    fn test_config_serialization() {
        let config = Config::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("gateway"));
        assert!(json.contains("agent"));
    }

    #[test]
    fn test_parse_yaml_config() {
        let yaml = r#"
gateway:
  bind: "127.0.0.1:19999"
  verbose: true
agent:
  model: "test-model"
  api_base: "https://test.example.com"
"#;
        let config = parse_config(yaml, "yaml").unwrap();
        assert_eq!(config.gateway.bind, "127.0.0.1:19999");
        assert!(config.gateway.verbose);
        assert_eq!(config.agent.model, "test-model");
    }

    #[test]
    fn test_serialize_yaml_config() {
        let config = Config::default();
        let yaml = serialize_config(&config, "yaml").unwrap();
        assert!(yaml.contains("gateway"));
        assert!(yaml.contains("agent"));
    }

    #[test]
    fn test_parse_json_config() {
        let json = r#"{"agent": {"model": "gpt-4"}, "gateway": {"bind": "0.0.0.0:9000"}}"#;
        let config = parse_config(json, "json").unwrap();
        assert_eq!(config.agent.model, "gpt-4");
        assert_eq!(config.gateway.bind, "0.0.0.0:9000");
    }
}
