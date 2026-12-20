//! Provider abstraction for TinyClaw.
//!
//! This is a deliberately small port of ZeroClaw's provider layer. It keeps the
//! four things that actually matter for talking to an LLM API:
//!
//! - **url**   — a family -> default base URL table (with `api_base` override)
//! - **key**   — one auth-style switch (Bearer / x-api-key / none)
//! - **modellist** — dynamic `GET {url}/models` once a key is configured
//! - **modelID**   — the configured model id, sent verbatim to the API
//!
//! Plus a tiny **failback**: if the configured URL fails, retry the family
//! default endpoint.
//!
//! Explicitly *not* ported: routing, max_tokens tuning, context-window
//! discovery / pricing / catalogs. Those belong to the runtime, not here.

use async_trait::async_trait;
use serde_json::Value;

use crate::agent::tools::Tool;
use crate::common::{Error, Result};

/// How the API key is placed on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthStyle {
    /// `Authorization: Bearer <key>` (the vast majority of OpenAI-compatible APIs)
    #[default]
    Bearer,
    /// `x-api-key: <key>` (Anthropic native)
    XApiKey,
    /// No credential header (local servers such as Ollama)
    None,
}

impl AuthStyle {
    /// Build the (name, value) auth header pair for this style.
    pub fn default_headers(self, key: Option<&str>) -> Vec<(String, String)> {
        let Some(key) = key.filter(|k| !k.trim().is_empty()) else {
            return Vec::new();
        };
        match self {
            AuthStyle::Bearer => vec![("Authorization".into(), format!("Bearer {}", key.trim()))],
            AuthStyle::XApiKey => vec![("x-api-key".into(), key.trim().to_string())],
            AuthStyle::None => Vec::new(),
        }
    }
}

/// Static description of one provider family.
#[derive(Debug, Clone, Copy)]
pub struct ProviderSpec {
    pub family: &'static str,
    pub display: &'static str,
    pub default_url: &'static str,
    pub auth: AuthStyle,
}

impl ProviderSpec {
    pub const fn new(
        family: &'static str,
        display: &'static str,
        default_url: &'static str,
        auth: AuthStyle,
    ) -> Self {
        Self {
            family,
            display,
            default_url,
            auth,
        }
    }
}

/// A tool call normalized across wire formats.
#[derive(Debug, Clone)]
pub struct ToolCallSpec {
    pub id: String,
    pub name: String,
    /// Always an object value (arguments parsed from JSON where needed).
    pub input: Value,
}

/// A normalized chat reply. `assistant_message` / `tool_result_messages` are
/// already in the provider's own wire format, ready to append to the message
/// list that will be sent on the next tool-loop turn.
#[derive(Debug, Clone)]
pub struct ChatReply {
    pub text: String,
    pub tool_calls: Vec<ToolCallSpec>,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub assistant_message: Value,
}

impl ChatReply {
    fn plain(text: String) -> Self {
        Self {
            text,
            tool_calls: Vec::new(),
            input_tokens: None,
            output_tokens: None,
            assistant_message: Value::Null,
        }
    }
}

/// The provider contract. Transport (auth headers, URL failback, JSON POST and
/// model listing) has a default implementation; wire-format details are left
/// to each family implementation.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    // ---- identity / config (url + key + modelID) ----
    fn spec(&self) -> &ProviderSpec;
    fn base_url(&self) -> &str;
    fn model_id(&self) -> &str;
    fn api_key(&self) -> Option<&str>;
    fn http(&self) -> &reqwest::Client;

    /// Endpoint candidates, in order. The configured URL wins; the family
    /// default is appended as a failback when it differs.
    fn endpoints(&self) -> Vec<String> {
        let configured = self.base_url().trim().trim_end_matches('/');
        let fallback = self.spec().default_url.trim().trim_end_matches('/');
        let mut out = Vec::new();
        if !configured.is_empty() {
            out.push(configured.to_string());
        }
        if !fallback.is_empty() && !out.iter().any(|u| u == fallback) {
            out.push(fallback.to_string());
        }
        if out.is_empty() {
            out.push(self.spec().default_url.to_string());
        }
        out
    }

    /// Auth headers placed on each request. Override to add family-specific
    /// headers (e.g. Anthropic's `anthropic-version`).
    fn auth_headers(&self) -> Vec<(String, String)> {
        self.spec().auth.default_headers(self.api_key())
    }

    /// Whether this provider can take the native tool-calling loop.
    fn supports_tools(&self) -> bool {
        true
    }

    fn build_chat_request(&self, messages: &[Value], tools: &[Tool], system: &str) -> Value;

    fn chat_path(&self) -> String;

    fn parse_chat_response(&self, body: Value) -> Result<ChatReply>;

    fn tool_result_messages(&self, calls: &[ToolCallSpec], outputs: &[String]) -> Vec<Value>;

    // ---- transport (shared defaults) ----
    /// POST JSON to `path` on each endpoint in order until one succeeds.
    async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let mut last_error: Option<Error> = None;
        for base in self.endpoints() {
            let url = join_url(&base, path);
            let mut request = self.http().post(&url).json(body);
            for (name, value) in self.auth_headers() {
                request = request.header(name, value);
            }
            match request.send().await {
                Ok(response) if response.status().is_success() => {
                    return response
                        .json::<Value>()
                        .await
                        .map_err(|e| Error::Network(e.to_string()));
                }
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    last_error = Some(Error::Agent(format!("API error: {} - {}", status, text)));
                }
                Err(e) => {
                    last_error = Some(Error::Network(e.to_string()));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| Error::Agent("no usable endpoint".into())))
    }

    /// Dynamic model list: `GET {url}/models` once a key is present. Returns an
    /// empty list when unauthenticated (no key == no catalog call).
    async fn list_models(&self) -> Result<Vec<String>> {
        if self.api_key().is_none() {
            return Ok(Vec::new());
        }
        for base in self.endpoints() {
            let url = join_url(&base, "/models");
            let mut request = self.http().get(&url);
            for (name, value) in self.auth_headers() {
                request = request.header(name, value);
            }
            let Ok(response) = request.send().await else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let Ok(body) = response.json::<Value>().await else {
                continue;
            };
            let models = parse_model_ids(&body);
            if !models.is_empty() {
                return Ok(models);
            }
        }
        Ok(Vec::new())
    }

    /// Simple one-shot chat without the tool loop (used by summarize/stream
    /// call sites that only need plain text).
    async fn simple_chat(&self, system: &str, message: &str) -> Result<String>;
}

/// Join a base URL and a path without duplicating slashes.
pub fn join_url(base: &str, path: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let path = if path.starts_with('/') { path } else { path };
    format!("{}{}", base, path)
}

/// Parse `{"data":[{"id":"..."}]}` into a sorted, deduplicated id list.
pub fn parse_model_ids(body: &Value) -> Vec<String> {
    let Some(items) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// OpenAI-compatible wire format — covers the OpenAI family plus the ~60
/// OpenAI-compatible families from ZeroClaw (deepseek, glm, qwen, moonshot,
/// groq, mistral, ...). Adding a new family is one row in the registry.
pub struct CompatProvider {
    spec: ProviderSpec,
    base_url: String,
    api_key: Option<String>,
    model_id: String,
    http: reqwest::Client,
    /// Legacy behavior: OpenAI-style bases get `/<version>/chat/completions`
    /// (v4 for GLM models, v1 otherwise). New families carry their own path in
    /// the default URL, so only the `openai` family uses the legacy versioning.
    legacy_versioned_path: bool,
}

impl CompatProvider {
    pub fn new(
        spec: ProviderSpec,
        base_url: String,
        api_key: Option<String>,
        model_id: String,
    ) -> Self {
        let legacy_versioned_path = spec.family == "openai";
        Self {
            spec,
            base_url,
            api_key,
            model_id,
            http: reqwest::Client::new(),
            legacy_versioned_path,
        }
    }

    fn chat_url(&self) -> String {
        // Full URL for callers/tests that need the absolute endpoint. Uses the
        // same path logic as `chat_path()` so the two cannot drift apart.
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            return base.to_string();
        }
        format!("{}{}", base, self.chat_path())
    }
}

#[async_trait]
impl LlmProvider for CompatProvider {
    fn spec(&self) -> &ProviderSpec {
        &self.spec
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
    fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }
    fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn chat_path(&self) -> String {
        // A relative path. `post_json` joins it onto each endpoint base, so it
        // must never contain a scheme or host — otherwise the base and the
        // full URL get concatenated (e.g. api.openai.com/v1 + http://.../v1).
        let base = self.base_url.trim().trim_end_matches('/');
        let has_version = base.rsplit('/').next().map(|s| {
            s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit())
        }).unwrap_or(false);
        if self.legacy_versioned_path && !has_version {
            let version = if self.model_id.starts_with("glm") { "v4" } else { "v1" };
            return format!("/{}/chat/completions", version);
        }
        "/chat/completions".to_string()
    }

    fn build_chat_request(&self, messages: &[Value], tools: &[Tool], system: &str) -> Value {
        let mut all_messages = vec![serde_json::json!({
            "role": "system",
            "content": system
        })];
        all_messages.extend(messages.iter().cloned());

        let openai_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema
                    }
                })
            })
            .collect();

        serde_json::json!({
            "model": self.model_id,
            "messages": all_messages,
            "max_tokens": 1024,
            "tools": openai_tools
        })
    }

    fn parse_chat_response(&self, body: Value) -> Result<ChatReply> {
        let choice = body
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first());
        let Some(choice) = choice else {
            return Err(Error::Agent("empty choices in provider response".into()));
        };
        let message = choice.get("message").cloned().unwrap_or(Value::Null);

        let input_tokens = body
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let output_tokens = body
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);

        let text = message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let tool_calls = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|tc| {
                        let id = tc.get("id").and_then(Value::as_str)?.to_string();
                        let function = tc.get("function")?;
                        let name = function.get("name").and_then(Value::as_str)?.to_string();
                        let input = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .unwrap_or_else(|| serde_json::json!({}));
                        Some(ToolCallSpec { id, name, input })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        Ok(ChatReply {
            text,
            tool_calls,
            input_tokens,
            output_tokens,
            assistant_message: message,
        })
    }

    fn tool_result_messages(&self, calls: &[ToolCallSpec], outputs: &[String]) -> Vec<Value> {
        calls
            .iter()
            .zip(outputs.iter())
            .map(|(call, content)| {
                serde_json::json!({
                    "role": "tool",
                    "content": content,
                    "tool_call_id": call.id
                })
            })
            .collect()
    }

    async fn simple_chat(&self, system: &str, message: &str) -> Result<String> {
        if self.api_key().is_none() {
            return Err(Error::Agent("API key not configured".into()));
        }
        let body = serde_json::json!({
            "model": self.model_id,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": message}
            ],
            "max_tokens": 1024
        });
        let response = self.post_json(&self.chat_path(), &body).await?;
        Ok(response
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }
}

/// Native Anthropic wire (`POST /v1/messages`, `x-api-key`, top-level
/// `system`, content blocks). Cannot be folded into the OpenAI-compatible
/// implementation — the request and response shapes are fundamentally
/// different.
pub struct AnthropicProvider {
    spec: ProviderSpec,
    base_url: String,
    api_key: Option<String>,
    model_id: String,
    http: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(base_url: String, api_key: Option<String>, model_id: String) -> Self {
        Self {
            spec: ProviderSpec::new(
                "anthropic",
                "Anthropic",
                "https://api.anthropic.com",
                AuthStyle::XApiKey,
            ),
            base_url,
            api_key,
            model_id,
            http: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn spec(&self) -> &ProviderSpec {
        &self.spec
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
    fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }
    fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn chat_path(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/v1/messages") {
            base.to_string()
        } else {
            format!("{}/v1/messages", base)
        }
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        let mut headers = self.spec().auth.default_headers(self.api_key());
        // `anthropic-version` is mandatory on the native wire.
        headers.push(("anthropic-version".into(), "2023-06-01".into()));
        headers
    }

    fn build_chat_request(&self, messages: &[Value], tools: &[Tool], system: &str) -> Value {
        let anthropic_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema
                })
            })
            .collect();
        serde_json::json!({
            "model": self.model_id,
            "max_tokens": 1024,
            "messages": messages,
            "system": system,
            "tools": anthropic_tools
        })
    }

    fn parse_chat_response(&self, body: Value) -> Result<ChatReply> {
        let input_tokens = body
            .get("usage")
            .and_then(|u| u.get("input_tokens"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let output_tokens = body
            .get("usage")
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);

        let content = body.get("content").and_then(Value::as_array);
        let text = content
            .and_then(|arr| {
                arr.iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .next()
            })
            .unwrap_or("")
            .to_string();

        let tool_use_blocks: Vec<Value> = content
            .map(|arr| {
                arr.iter()
                    .filter(|c| c.get("tool_use").is_some())
                    .filter_map(|c| c.get("tool_use").cloned())
                    .collect()
            })
            .unwrap_or_default();

        let tool_calls = tool_use_blocks
            .iter()
            .filter_map(|block| {
                Some(ToolCallSpec {
                    id: block.get("id")?.as_str()?.to_string(),
                    name: block.get("name")?.as_str()?.to_string(),
                    input: block
                        .get("input")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({})),
                })
            })
            .collect();

        let assistant_message = if tool_use_blocks.is_empty() {
            Value::Null
        } else {
            serde_json::json!({ "role": "assistant", "content": tool_use_blocks })
        };

        Ok(ChatReply {
            text,
            tool_calls,
            input_tokens,
            output_tokens,
            assistant_message,
        })
    }

    fn tool_result_messages(&self, calls: &[ToolCallSpec], outputs: &[String]) -> Vec<Value> {
        calls
            .iter()
            .zip(outputs.iter())
            .map(|(call, content)| {
                serde_json::json!({
                    "role": "tool",
                    "content": content,
                    "tool_use_id": call.id
                })
            })
            .collect()
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        // Anthropic has no native `/models` listing; without a catalog probe
        // there is nothing useful to return.
        Ok(Vec::new())
    }

    async fn simple_chat(&self, system: &str, message: &str) -> Result<String> {
        if self.api_key().is_none() {
            return Err(Error::Agent("API key not configured".into()));
        }
        let body = serde_json::json!({
            "model": self.model_id,
            "max_tokens": 1024,
            "system": system,
            "messages": [{"role": "user", "content": message}]
        });
        let response = self.post_json(&self.chat_path(), &body).await?;
        Ok(response
            .get("content")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find_map(|c| c.get("text").and_then(Value::as_str))
            })
            .unwrap_or("")
            .to_string())
    }
}

/// Ollama local server. No auth, no native tools in this minimal port.
pub struct OllamaProvider {
    spec: ProviderSpec,
    base_url: String,
    model_id: String,
    http: reqwest::Client,
}

impl OllamaProvider {
    pub fn new(base_url: String, model_id: String) -> Self {
        Self {
            spec: ProviderSpec::new(
                "ollama",
                "Ollama",
                "http://localhost:11434",
                AuthStyle::None,
            ),
            base_url,
            model_id,
            http: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    fn spec(&self) -> &ProviderSpec {
        &self.spec
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
    fn api_key(&self) -> Option<&str> {
        None
    }
    fn http(&self) -> &reqwest::Client {
        &self.http
    }
    fn supports_tools(&self) -> bool {
        false
    }

    fn chat_path(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base == "https://api.anthropic.com" || base.is_empty() {
            "http://localhost:11434/api/generate".to_string()
        } else {
            format!("{}/api/generate", base)
        }
    }

    fn build_chat_request(&self, _messages: &[Value], _tools: &[Tool], _system: &str) -> Value {
        Value::Null
    }

    fn parse_chat_response(&self, body: Value) -> Result<ChatReply> {
        Ok(ChatReply::plain(
            body.get("response")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ))
    }

    fn tool_result_messages(&self, _calls: &[ToolCallSpec], _outputs: &[String]) -> Vec<Value> {
        Vec::new()
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        for base in self.endpoints() {
            let url = join_url(&base, "/api/tags");
            let Ok(response) = self.http().get(&url).send().await else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let Ok(body) = response.json::<Value>().await else {
                continue;
            };
            let models: Vec<String> = body
                .get("models")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if !models.is_empty() {
                return Ok(models);
            }
        }
        Ok(Vec::new())
    }

    async fn simple_chat(&self, system: &str, message: &str) -> Result<String> {
        let prompt = if system.is_empty() {
            message.to_string()
        } else {
            format!("{}\n\n{}", system, message)
        };
        let body = serde_json::json!({ "model": self.model_id, "prompt": prompt, "stream": false });
        let response = self.post_json(&self.chat_path(), &body).await?;
        Ok(response
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }
}

/// Family -> default URL table, copied from ZeroClaw's `CompatFamilySpec`
/// defaults. `default_url` is only a failback; an explicit `api_base` always
/// wins. Anthropic / Ollama are handled by their own impls.
pub const COMPAT_FAMILIES: &[ProviderSpec] = &[
    ProviderSpec::new(
        "openai",
        "OpenAI",
        "https://api.openai.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new("azure", "Azure OpenAI", "", AuthStyle::Bearer),
    ProviderSpec::new(
        "vercel",
        "Vercel AI Gateway",
        "https://ai-gateway.vercel.sh/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "cloudflare",
        "Cloudflare AI Gateway",
        "https://gateway.ai.cloudflare.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "atlascloud",
        "Atlas Cloud",
        "https://api.atlascloud.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "cheaperinference",
        "CheaperInference",
        "https://api.cheaperinference.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new("bf16", "BF16", "https://api.bf16.ai/v1", AuthStyle::Bearer),
    ProviderSpec::new(
        "lowrefusal",
        "LowRefusal",
        "https://lowrefusal.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "obscurify",
        "Obscurify",
        "https://obscurify.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "zerorouter",
        "ZeroRouter",
        "https://zerorouter.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "synthetic",
        "Synthetic",
        "https://api.synthetic.new/openai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "opencode",
        "OpenCode Zen",
        "https://opencode.ai/zen/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "doubao",
        "Doubao",
        "https://ark.cn-beijing.volces.com/api/v3",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "mistral",
        "Mistral",
        "https://api.mistral.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "deepseek",
        "DeepSeek",
        "https://api.deepseek.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "together",
        "Together",
        "https://api.together.xyz/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "crusoe",
        "Crusoe",
        "https://api.inference.crusoecloud.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "fireworks",
        "Fireworks",
        "https://api.fireworks.ai/inference/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "novita",
        "Novita",
        "https://api.novita.ai/openai",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "perplexity",
        "Perplexity",
        "https://api.perplexity.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "cohere",
        "Cohere",
        "https://api.cohere.com/compatibility",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "sglang",
        "SGLang",
        "http://localhost:30000/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "vllm",
        "vLLM",
        "http://localhost:8000/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "astrai",
        "Astrai",
        "https://as-trai.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "siliconflow",
        "SiliconFlow",
        "https://api.siliconflow.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "aihubmix",
        "AiHubMix",
        "https://aihubmix.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "litellm",
        "LiteLLM",
        "http://localhost:4000/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "cerebras",
        "Cerebras",
        "https://api.cerebras.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "sambanova",
        "SambaNova",
        "https://api.sambanova.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "hyperbolic",
        "Hyperbolic",
        "https://api.hyperbolic.xyz/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "deepinfra",
        "DeepInfra",
        "https://api.deepinfra.com/v1/openai",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "huggingface",
        "Hugging Face",
        "https://router.huggingface.co/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "ai21",
        "AI21",
        "https://api.ai21.com/studio/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new("reka", "Reka", "https://api.reka.ai/v1", AuthStyle::Bearer),
    ProviderSpec::new(
        "baseten",
        "Baseten",
        "https://inference.baseten.co/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "nscale",
        "Nscale",
        "https://inference.api.nscale.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "anyscale",
        "Anyscale",
        "https://api.endpoints.anyscale.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "nebius",
        "Nebius",
        "https://api.tokenfactory.nebius.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "friendli",
        "Friendli",
        "https://api.friendli.ai/serverless/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "lepton",
        "Lepton",
        "https://llama3-1-405b.lepton.run/api/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "manifest",
        "Manifest",
        "https://app.manifest.build/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "morph",
        "Morph",
        "https://api.morphllm.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "github_models",
        "GitHub Models",
        "https://models.github.ai/inference",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "upstage",
        "Upstage",
        "https://api.upstage.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "featherless",
        "Featherless",
        "https://api.featherless.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "arcee",
        "Arcee",
        "https://api.arcee.ai/api/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "lambda_ai",
        "Lambda AI",
        "https://api.lambda.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "inception",
        "Inception",
        "https://api.inceptionlabs.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "stepfun",
        "StepFun",
        "https://api.stepfun.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "baichuan",
        "Baichuan",
        "https://api.baichuan-ai.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "yi",
        "Yi",
        "https://api.lingyiwanwu.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "hunyuan",
        "Hunyuan",
        "https://api.hunyuan.cloud.tencent.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "qwen",
        "Qwen",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "moonshot",
        "Moonshot",
        "https://api.moonshot.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "glm",
        "GLM / Zhipu",
        "https://open.bigmodel.cn/api/paas/v4",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "zai",
        "Z.ai",
        "https://api.z.ai/api/coding/paas/v4",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "minimax",
        "MiniMax",
        "https://api.minimax.io/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "qianfan",
        "Qianfan",
        "https://qianfan.baidubce.com/v2",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "avian",
        "Avian",
        "https://api.avian.io/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "deepmyst",
        "DeepMyst",
        "https://api.deepmyst.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "venice",
        "Venice",
        "https://api.venice.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "nearai",
        "NEAR AI",
        "https://cloud-api.near.ai/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "atomic_chat",
        "Atomic Chat",
        "http://127.0.0.1:1337/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "nvidia",
        "NVIDIA NIM",
        "https://integrate.api.nvidia.com/v1",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new(
        "kilo",
        "Kilo",
        "https://api.kilo.ai/api/gateway",
        AuthStyle::Bearer,
    ),
    ProviderSpec::new("custom", "Custom", "", AuthStyle::Bearer),
];

/// Resolve a family string (including common aliases) to a static spec.
pub fn resolve_spec(family: &str) -> Option<&'static ProviderSpec> {
    let family = family.trim().to_ascii_lowercase();
    let canonical = match family.as_str() {
        // legacy TinyClaw names
        "anthropic" | "claude" => "anthropic",
        "openai" | "gpt" => "openai",
        "ollama" => "ollama",
        // ZeroClaw-style aliases
        "kimi" | "moonshot-cn" | "moonshot-intl" => "moonshot",
        "zhipu" | "bigmodel" | "glm-cn" | "glm-global" => "glm",
        "z.ai" | "zai-global" | "zai-cn" => "zai",
        "dashscope" | "aliyun" | "bailian" => "qwen",
        "volcengine" | "ark" => "doubao",
        "azure_openai" | "azure-openai" => "azure",
        "together-ai" => "together",
        "fireworks-ai" => "fireworks",
        "nvidia-nim" => "nvidia",
        "lm-studio" => "lmstudio",
        other => other,
    };
    if canonical == "anthropic" {
        return Some(&ANTHROPIC_SPEC);
    }
    if canonical == "ollama" {
        return Some(&OLLAMA_SPEC);
    }
    COMPAT_FAMILIES.iter().find(|s| s.family == canonical)
}

static ANTHROPIC_SPEC: ProviderSpec = ProviderSpec::new(
    "anthropic",
    "Anthropic",
    "https://api.anthropic.com",
    AuthStyle::XApiKey,
);
static OLLAMA_SPEC: ProviderSpec = ProviderSpec::new(
    "ollama",
    "Ollama",
    "http://localhost:11434",
    AuthStyle::None,
);

/// Guess the family from a model id when no explicit provider is configured.
pub fn family_from_model(model: &str) -> &'static str {
    let m = model.to_ascii_lowercase();
    if m.starts_with("claude-") || m.starts_with("anthropic/") {
        return "anthropic";
    }
    if m.starts_with("gpt-")
        || m.starts_with("openai/")
        || m.starts_with("o1")
        || m.starts_with("o3")
    {
        return "openai";
    }
    if m.starts_with("deepseek") {
        return "deepseek";
    }
    if m.starts_with("glm-") || m.starts_with("glm/") {
        return "glm";
    }
    if m.starts_with("qwen") {
        return "qwen";
    }
    if m.starts_with("kimi") || m.starts_with("moonshot") {
        return "moonshot";
    }
    if m.starts_with("grok") {
        return "xai";
    }
    if m.starts_with("gemini") {
        return "gemini";
    }
    if m.starts_with("llama") || m.starts_with("qwen2.5") || m.starts_with("phi") {
        return "ollama";
    }
    "openai"
}

/// Strip a concatenated trailing URL from a mis-pasted api_base, e.g.
/// "http://localhost:8000/v1http://10.0.0.5/v1" -> "http://localhost:8000/v1".
/// Keeps only the first absolute http(s) URL.
pub fn sanitize_base_url(raw: &str) -> String {
    let s = raw.trim();
    // A second scheme marker after the first one means two URLs were pasted
    // together (e.g. "http://localhost:8000/v1http://10.0.0.5/v1").
    let first_scheme = s.find("://").unwrap_or(s.len());
    let mut second: Option<usize> = None;
    for pattern in ["http://", "https://"] {
        let mut from = 0;
        while let Some(pos) = s[from..].find(pattern) {
            let abs = from + pos;
            if abs > first_scheme {
                second = Some(second.map_or(abs, |b: usize| b.min(abs)));
                break;
            }
            from = abs + pattern.len();
        }
    }
    let Some(cut) = second else {
        return s.trim_end_matches('/').to_string();
    };
    let first = &s[..cut];
    let rest = &s[cut..];
    // The pasted-together case usually leaves a provider default (localhost)
    // in front of the user's real endpoint. Keep the non-local one.
    let first_is_local = first.contains("localhost") || first.contains("127.0.0.1");
    let rest_is_local = rest.contains("localhost") || rest.contains("127.0.0.1");
    let picked = if first_is_local && !rest_is_local { rest } else { first };
    picked.trim_end_matches('/').to_string()
}

/// Build a provider from an explicit family, falling back to model-id guessing.
pub fn build_provider(
    family: Option<&str>,
    model_id: &str,
    api_key: Option<String>,
    api_base: Option<&str>,
) -> Box<dyn LlmProvider> {
    let family = family
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| family_from_model(model_id));
    let spec = resolve_spec(family)
        .cloned()
        .unwrap_or_else(|| ProviderSpec::new("custom", "Custom", "", AuthStyle::Bearer));

    let base = api_base
        .filter(|b| !b.trim().is_empty())
        .map(sanitize_base_url)
        .unwrap_or_else(|| spec.default_url.to_string());

    match spec.family {
        "anthropic" => Box::new(AnthropicProvider::new(base, api_key, model_id.to_string())),
        "ollama" => Box::new(OllamaProvider::new(base, model_id.to_string())),
        _ => Box::new(CompatProvider::new(
            spec,
            base,
            api_key,
            model_id.to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_families_and_aliases() {
        assert_eq!(resolve_spec("anthropic").unwrap().family, "anthropic");
        assert_eq!(resolve_spec("openai").unwrap().family, "openai");
        assert_eq!(resolve_spec("ollama").unwrap().family, "ollama");
        assert_eq!(resolve_spec("deepseek").unwrap().family, "deepseek");
        assert_eq!(resolve_spec("kimi").unwrap().family, "moonshot");
        assert_eq!(resolve_spec("zhipu").unwrap().family, "glm");
        assert!(resolve_spec("does-not-exist").is_none());
    }

    #[test]
    fn guesses_family_from_model_id() {
        assert_eq!(family_from_model("claude-sonnet-4"), "anthropic");
        assert_eq!(family_from_model("gpt-4o"), "openai");
        assert_eq!(family_from_model("deepseek-chat"), "deepseek");
        assert_eq!(family_from_model("glm-4.6"), "glm");
        assert_eq!(family_from_model("llama3.2"), "ollama");
    }

    #[test]
    fn sanitizes_user_reported_url() {
        let raw = "http://localhost:8000/v1http://172.16.130.54:17863/v1";
        assert_eq!(sanitize_base_url(raw), "http://172.16.130.54:17863/v1");
    }

    #[test]
    fn sanitizes_concatenated_base_url() {
        assert_eq!(
            sanitize_base_url("http://localhost:8000/v1http://172.16.0.5/v1"),
            "http://172.16.0.5/v1"
        );
        assert_eq!(
            sanitize_base_url("https://api.deepseek.com/v1https://x.example/v1"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            sanitize_base_url("http://10.0.0.5:8000/v1/"),
            "http://10.0.0.5:8000/v1"
        );
    }

    #[test]
    fn endpoint_failback_order() {
        let p = CompatProvider::new(
            *resolve_spec("deepseek").unwrap(),
            "https://my-proxy.example.com".into(),
            Some("sk-test".into()),
            "deepseek-chat".into(),
        );
        let urls = p.endpoints();
        assert_eq!(urls[0], "https://my-proxy.example.com");
        assert_eq!(urls[1], "https://api.deepseek.com/v1");
    }

    #[test]
    fn auth_headers_shape() {
        let bearer = CompatProvider::new(
            *resolve_spec("openai").unwrap(),
            "https://api.openai.com/v1".into(),
            Some("sk-123".into()),
            "gpt-4o".into(),
        );
        assert_eq!(
            bearer.auth_headers(),
            vec![("Authorization".into(), "Bearer sk-123".into())]
        );

        let anthropic = AnthropicProvider::new(
            "https://api.anthropic.com".into(),
            Some("sk-ant-1".into()),
            "claude-x".into(),
        );
        let headers = anthropic.auth_headers();
        assert!(headers.contains(&("x-api-key".into(), "sk-ant-1".into())));
        assert!(headers.contains(&("anthropic-version".into(), "2023-06-01".into())));

        let ollama = OllamaProvider::new("http://localhost:11434".into(), "llama3".into());
        assert!(ollama.auth_headers().is_empty());
    }

    #[test]
    fn parses_model_ids() {
        let body = serde_json::json!({"data": [
            {"id": "gpt-4o"}, {"id": "gpt-4o-mini"}, {"id": "gpt-4o"}
        ]});
        assert_eq!(parse_model_ids(&body), vec!["gpt-4o", "gpt-4o-mini"]);
    }

    #[test]
    fn chat_url_keeps_full_endpoint() {
        let p = CompatProvider::new(
            *resolve_spec("custom").unwrap(),
            "https://x.example/v1/chat/completions".into(),
            None,
            "m".into(),
        );
        assert_eq!(p.chat_url(), "https://x.example/v1/chat/completions");
    }

    #[test]
    fn chat_url_no_double_v1_for_openai() {
        // A configured base already ending in /v1 must not get another /v1.
        let p = CompatProvider::new(
            *resolve_spec("openai").unwrap(),
            "http://172.16.130.54:17863/v1".into(),
            None,
            "cn:hy4flash".into(),
        );
        assert_eq!(
            p.chat_url(),
            "http://172.16.130.54:17863/v1/chat/completions"
        );
        // A bare host still gets the legacy /v1 segment.
        let p2 = CompatProvider::new(
            *resolve_spec("openai").unwrap(),
            "https://api.openai.com".into(),
            None,
            "gpt-4".into(),
        );
        assert_eq!(p2.chat_url(), "https://api.openai.com/v1/chat/completions");
    }

    #[test]
    fn chat_path_is_relative_never_full_url() {
        // The real root cause: post_json joins chat_path onto the endpoint
        // base. chat_path must be a bare path, never a full URL, or the two
        // get concatenated into `https://api.openai.com/v1http://...`.
        let p = CompatProvider::new(
            *resolve_spec("openai").unwrap(),
            "http://172.16.130.54:17863/v1".into(),
            None,
            "cn:hy4flash".into(),
        );
        assert_eq!(p.chat_path(), "/chat/completions");
        assert!(!p.chat_path().contains("http"));
        let p2 = CompatProvider::new(
            *resolve_spec("openai").unwrap(),
            "https://api.openai.com".into(),
            None,
            "gpt-4".into(),
        );
        assert_eq!(p2.chat_path(), "/v1/chat/completions");
    }

    #[test]
    fn build_provider_uses_configured_base_for_guessed_family() {
        // Reproduces the reported case: no explicit provider/family, so the
        // model id "cn:hy4flash" guesses a compat family. The configured base
        // must win and the URL must not be concatenated with a default URL.
        let p = build_provider(
            None,
            "cn:hy4flash",
            None,
            Some("http://172.16.130.54:17863/v1"),
        );
        let dynp: &dyn LlmProvider = p.as_ref();
        let url = dynp.endpoints().first().cloned().unwrap_or_default();
        assert_eq!(url, "http://172.16.130.54:17863/v1");
        assert!(!url.contains("api.openai.com"));
        let chat = format!("{}/chat/completions", url.trim_end_matches('/'));
        assert_eq!(chat, "http://172.16.130.54:17863/v1/chat/completions");
    }
}
