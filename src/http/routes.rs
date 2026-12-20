//! HTTP routes

use crate::agent::retry::CircuitState;
use crate::agent::{
    Agent, ContextHealthMonitor, MemoryManager, Scheduler, SessionAccomplishmentsManager,
    SessionNoteUpdate, SessionNotesManager, SessionProfileManager, SessionSkillManager,
    SkillRegistry, SuggestionManager, ToolPatternLearner, TurnFeedbackManager, TurnHistoryManager,
};
use crate::config::{default_config_path, Config};
use crate::gateway::events::{Event, EventEmitter};
use crate::gateway::messages::handle_request;
use crate::gateway::protocol::Request;
use crate::gateway::server::ServerState;
use crate::gateway::session::SessionManager;
use crate::metrics::{collector::SystemMetrics, MetricsCollector};
use crate::preferences::{PreferencesManager, UserPreferences, UserPreferencesUpdate};
use crate::ratelimit::RateLimiter;
use crate::types::{Role, SessionHistory};
use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    response::{
        sse::{Event as SseEvent, Sse},
        Json,
    },
    routing::{get, post},
    Router,
};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use http::StatusCode as HttpStatusCode;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::broadcast;
use tower_http::services::ServeDir;
use tracing::{error, info};

/// HTTP Server state
pub struct HttpState {
    pub config: Arc<RwLock<Config>>,
    /// Gateway handler context — shared with the standalone WebSocket server so
    /// the same JSON-RPC methods are served over the same-origin /api/ws endpoint.
    pub ws_ctx: crate::gateway::messages::HandlerContext,
    pub session_manager: Arc<SessionManager>,
    pub history_manager: Arc<crate::persistence::HistoryManager>,
    #[allow(dead_code)]
    pub agent: Arc<Agent>,
    pub shutdown_tx: broadcast::Sender<()>,
    pub start_time: Instant,
    pub metrics: Arc<MetricsCollector>,
    pub rate_limiter: Arc<RateLimiter>,
    pub server_state: ServerState,
    pub skill_registry: Arc<SkillRegistry>,
    pub skill_manager: Arc<SessionSkillManager>,
    pub event_emitter: Arc<EventEmitter>,
    pub scheduler: Arc<Scheduler>,
    pub preferences: Arc<PreferencesManager>,
    pub session_notes: Arc<SessionNotesManager>,
    pub suggestion_manager: Arc<SuggestionManager>,
    pub memory_manager: Arc<MemoryManager>,
    pub turn_history: Arc<TurnHistoryManager>,
    pub turn_feedback: Arc<TurnFeedbackManager>,
    pub tool_pattern_learner: Arc<RwLock<ToolPatternLearner>>,
    #[allow(dead_code)]
    pub conversation_summary: Arc<RwLock<crate::agent::ConversationSummaryManager>>,
    #[allow(dead_code)]
    pub self_evaluation_manager: Arc<crate::agent::SelfEvaluationManager>,
    pub session_quality_manager: Arc<crate::agent::SessionQualityManager>,
    pub context_health_monitor: Arc<ContextHealthMonitor>,
    pub session_accomplishments: Arc<SessionAccomplishmentsManager>,
    pub session_profiles: Arc<SessionProfileManager>,
    pub skill_tracker: Arc<crate::agent::SkillTracker>,
    pub skill_synergy: Arc<crate::agent::SkillSynergyAnalyzer>,
    #[allow(dead_code)]
    pub tool_sequence_advisor: Arc<crate::agent::ToolSequenceAdvisor>,
    pub proactive_alerts: Arc<RwLock<crate::agent::ProactiveAlertManager>>,
}

/// Health check response
#[derive(Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub sessions: usize,
    pub uptime_seconds: u64,
    pub memory_usage: Option<MemoryInfo>,
}

/// Memory info
#[derive(Serialize)]
pub struct MemoryInfo {
    pub resident_set_kb: u64,
}

/// Status response
#[derive(Serialize)]
pub struct StatusResponse {
    pub version: String,
    pub model: String,
    pub sessions: usize,
    pub uptime_seconds: u64,
    pub gateway: GatewayStatus,
    pub tools: ToolsStatus,
}

/// Gateway status
#[derive(Serialize)]
pub struct GatewayStatus {
    pub bind_address: String,
    pub verbose: bool,
}

/// Tools status
#[derive(Serialize)]
pub struct ToolsStatus {
    pub exec_enabled: bool,
}

/// Active connections response
#[derive(Serialize)]
pub struct ConnectionsResponse {
    pub active_connections: usize,
    pub shutdown_timeout_secs: u64,
}

/// Session export response
#[derive(Serialize)]
pub struct SessionExportResponse {
    pub session_id: String,
    pub exported_at: String,
    pub message_count: usize,
    pub data: SessionHistory,
}

/// Session import request
#[derive(Deserialize)]
pub struct SessionImportRequest {
    pub session_id: String,
    pub data: SessionHistory,
}

/// Session import response
#[derive(Serialize)]
pub struct SessionImportResponse {
    pub success: bool,
    pub session_id: String,
    pub message_count: usize,
    pub error: Option<String>,
}

/// Health check handler
async fn health(State(state): State<Arc<HttpState>>) -> Json<HealthResponse> {
    let sessions = state.session_manager.list().len();
    let uptime = state.start_time.elapsed().as_secs();

    let memory = get_memory_info();

    Json(HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        sessions,
        uptime_seconds: uptime,
        memory_usage: memory,
    })
}

/// Status handler
async fn status(State(state): State<Arc<HttpState>>) -> Json<StatusResponse> {
    let config = state.config.read();
    let sessions = state.session_manager.list().len();
    let uptime = state.start_time.elapsed().as_secs();

    Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        model: config.agent.model.clone(),
        sessions,
        uptime_seconds: uptime,
        gateway: GatewayStatus {
            bind_address: config.gateway.bind.clone(),
            verbose: config.gateway.verbose,
        },
        tools: ToolsStatus {
            exec_enabled: config.tools.exec_enabled,
        },
    })
}

/// Active connections handler
async fn connections(State(state): State<Arc<HttpState>>) -> Json<ConnectionsResponse> {
    Json(ConnectionsResponse {
        active_connections: state
            .server_state
            .active_connections
            .load(std::sync::atomic::Ordering::SeqCst),
        shutdown_timeout_secs: state.server_state.shutdown_timeout_secs,
    })
}

/// Session export handler - export session history as JSON
async fn session_export(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<SessionExportResponse> {
    if let Some(history) = state.history_manager.get(&session_id) {
        let history = history.read();
        let message_count = history.messages.len();
        Json(SessionExportResponse {
            session_id: session_id.clone(),
            exported_at: Utc::now().to_rfc3339(),
            message_count,
            data: (*history).clone(),
        })
    } else {
        Json(SessionExportResponse {
            session_id,
            exported_at: Utc::now().to_rfc3339(),
            message_count: 0,
            data: SessionHistory::default(),
        })
    }
}

/// Session import handler - import session history from JSON
async fn session_import(
    State(state): State<Arc<HttpState>>,
    Json(request): Json<SessionImportRequest>,
) -> (HttpStatusCode, Json<SessionImportResponse>) {
    // Validate that the session_id matches
    if request.data.session_id != request.session_id {
        return (
            HttpStatusCode::BAD_REQUEST,
            Json(SessionImportResponse {
                success: false,
                session_id: request.session_id,
                message_count: 0,
                error: Some("Session ID mismatch between URL and payload".to_string()),
            }),
        );
    }

    // Validate messages have valid roles
    for msg in &request.data.messages {
        if !matches!(
            msg.role,
            Role::User | Role::Assistant | Role::System | Role::Tool
        ) {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(SessionImportResponse {
                    success: false,
                    session_id: request.session_id,
                    message_count: 0,
                    error: Some(format!("Invalid message role: {:?}", msg.role)),
                }),
            );
        }
    }

    // Import the session
    let message_count = request.data.messages.len();
    state
        .history_manager
        .import_session(&request.session_id, request.data);

    (
        HttpStatusCode::OK,
        Json(SessionImportResponse {
            success: true,
            session_id: request.session_id,
            message_count,
            error: None,
        }),
    )
}

/// Session delete response
#[derive(Serialize)]
pub struct SessionDeleteResponse {
    pub success: bool,
    pub session_id: String,
    pub error: Option<String>,
}

/// Session delete handler
async fn session_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<SessionDeleteResponse>) {
    // Prevent deleting the main session
    if session_id == "main" {
        return (
            HttpStatusCode::BAD_REQUEST,
            Json(SessionDeleteResponse {
                success: false,
                session_id,
                error: Some("Cannot delete the main session".to_string()),
            }),
        );
    }

    // Remove from session manager
    let removed = state.session_manager.remove(&session_id);

    if removed.is_none() {
        return (
            HttpStatusCode::NOT_FOUND,
            Json(SessionDeleteResponse {
                success: false,
                session_id,
                error: Some("Session not found".to_string()),
            }),
        );
    }

    // Remove history for this session
    state.history_manager.remove(&session_id);

    info!("HTTP: Deleted session: {}", session_id);

    (
        HttpStatusCode::OK,
        Json(SessionDeleteResponse {
            success: true,
            session_id,
            error: None,
        }),
    )
}

/// Session rename request
#[derive(Deserialize)]
pub struct SessionRenameRequest {
    pub label: Option<String>,
}

/// Session rename response
#[derive(Serialize)]
pub struct SessionRenameResponse {
    pub success: bool,
    pub session_id: String,
    pub label: Option<String>,
    pub error: Option<String>,
}

/// Session rename handler
async fn session_rename(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(request): Json<SessionRenameRequest>,
) -> (HttpStatusCode, Json<SessionRenameResponse>) {
    // Update session label
    let success = state
        .session_manager
        .rename(&session_id, request.label.clone());

    if !success {
        return (
            HttpStatusCode::NOT_FOUND,
            Json(SessionRenameResponse {
                success: false,
                session_id,
                label: None,
                error: Some("Session not found".to_string()),
            }),
        );
    }

    info!(
        "HTTP: Renamed session {} to {:?}",
        session_id, request.label
    );

    (
        HttpStatusCode::OK,
        Json(SessionRenameResponse {
            success: true,
            session_id,
            label: request.label,
            error: None,
        }),
    )
}

/// Config get handler - returns public config only (no secrets)
async fn config_get(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let config = state.config.read();
    let sanitized = serde_json::json!({
        "gateway": {
            "bind": config.gateway.bind,
            "verbose": config.gateway.verbose,
            "dataDir": config.gateway.data_dir,
        },
        "agent": {
            "model": config.agent.model,
            "provider": config.agent.provider,
            "apiBase": config.agent.api_base,
            "workspace": config.agent.workspace,
            // apiKey intentionally omitted - never expose secrets
        },
        "tools": config.tools,
        "models": config.models,
        "channels": config.channels,
    });
    Json(sanitized)
}

/// Config patch handler
async fn config_patch(
    State(state): State<Arc<HttpState>>,
    Json(new_config): Json<Config>,
) -> (HttpStatusCode, Json<Config>) {
    // Preserve existing secrets when PATCH omits them. config_get deliberately
    // never returns apiKey, so the UI cannot echo it back; a blank/absent key
    // must mean "keep the old one", not "clear it".
    let mut merged = new_config.clone();
    {
        let old = state.config.read().clone();
        if merged.agent.api_key.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
            merged.agent.api_key = old.agent.api_key.clone();
        }
        // Never persist a mis-pasted concatenated URL.
        merged.agent.api_base = crate::agent::provider::sanitize_base_url(&merged.agent.api_base);
        for m in merged.models.iter_mut() {
            if let Some(base) = m.base_url.clone() {
                let cleaned = crate::agent::provider::sanitize_base_url(&base);
                if !cleaned.is_empty() { m.base_url = Some(cleaned); }
            }
        }
        for m in merged.models.iter_mut() {
            if m.api_key.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
                if let Some(old_m) = old.models.iter().find(|o| o.name == m.name) {
                    m.api_key = old_m.api_key.clone();
                }
            }
        }
    }
    {
        let mut config = state.config.write();
        *config = merged.clone();
    }

    // Persist the updated config to disk so IM/channel edits survive a restart.
    // Write atomically (temp file + rename) to avoid corrupting config.json.
    if let Some(path) = default_config_path() {
        match crate::config::schema::serialize_config(&merged, "json") {
            Ok(text) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let tmp = path.with_extension("json.tmp");
                match std::fs::write(&tmp, text) {
                    Ok(_) => {
                        if let Err(e) = std::fs::rename(&tmp, &path) {
                            error!("Failed to rename config temp file: {}", e);
                        } else {
                            info!("Configuration persisted to {:?}", path);
                        }
                    }
                    Err(e) => error!("Failed to write config file: {}", e),
                }
            }
            Err(e) => error!("Failed to serialize config: {}", e),
        }
    } else {
        error!("Could not determine config path; config updated in memory only");
    }

    info!("Configuration updated");
    (HttpStatusCode::OK, Json(merged))
}

/// Config reload response
#[derive(Serialize)]
pub struct ConfigReloadResponse {
    pub success: bool,
    pub message: String,
}

/// Config reload handler - reloads config from disk
async fn config_reload(
    State(state): State<Arc<HttpState>>,
) -> (HttpStatusCode, Json<ConfigReloadResponse>) {
    // Try to find config file
    let config_path = match default_config_path() {
        Some(path) => path,
        None => {
            return (
                HttpStatusCode::INTERNAL_SERVER_ERROR,
                Json(ConfigReloadResponse {
                    success: false,
                    message: "Could not determine config path".to_string(),
                }),
            );
        }
    };

    if !config_path.exists() {
        return (
            HttpStatusCode::NOT_FOUND,
            Json(ConfigReloadResponse {
                success: false,
                message: format!("Config file not found at {:?}", config_path),
            }),
        );
    }

    // Try to load new config
    match crate::config::load_config(&config_path) {
        Ok(new_config) => {
            let mut config = state.config.write();
            *config = new_config;
            info!("Configuration reloaded from {:?}", config_path);
            (
                HttpStatusCode::OK,
                Json(ConfigReloadResponse {
                    success: true,
                    message: format!("Configuration reloaded from {:?}", config_path),
                }),
            )
        }
        Err(e) => {
            error!("Failed to reload config: {}", e);
            (
                HttpStatusCode::INTERNAL_SERVER_ERROR,
                Json(ConfigReloadResponse {
                    success: false,
                    message: format!("Failed to reload config: {}", e),
                }),
            )
        }
    }
}

/// List supported LLM provider families (from the compatibility registry).
/// Used by the WebUI Provider config page to populate the "select LLM" dropdown.
async fn providers_list() -> Json<serde_json::Value> {
    use crate::agent::provider::{AuthStyle, COMPAT_FAMILIES};
    let items: Vec<serde_json::Value> = COMPAT_FAMILIES
        .iter()
        .map(|s| {
            let auth = match s.auth {
                AuthStyle::Bearer => "bearer",
                AuthStyle::XApiKey => "x-api-key",
                AuthStyle::None => "none",
            };
            serde_json::json!({
                "family": s.family,
                "display": s.display,
                "default_url": s.default_url,
                "auth": auth,
            })
        })
        .collect();
    Json(serde_json::json!({ "providers": items }))
}

#[derive(Debug, Deserialize)]
struct ModelsFetchRequest {
    family: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    model_id: Option<String>,
}

/// Fetch the available model list from an upstream provider.
/// Delegates to the LlmProvider trait's list_models() (GET {base_url}/models).
async fn models_fetch(
    Json(req): Json<ModelsFetchRequest>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    use crate::agent::provider::build_provider;

    let family = req.family.as_deref().filter(|s| !s.trim().is_empty());
    let model_id = req
        .model_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("");
    let base = req.base_url.as_deref().filter(|s| !s.trim().is_empty());

    let provider = build_provider(family, model_id, req.api_key.clone(), base);
    match provider.list_models().await {
        Ok(models) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({ "success": true, "models": models })),
        ),
        Err(e) => (
            HttpStatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "success": false, "error": e.to_string() })),
        ),
    }
}

/// Shutdown handler
async fn shutdown(
    State(state): State<Arc<HttpState>>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    info!("Shutdown requested via HTTP");
    let _ = state.shutdown_tx.send(());
    (
        HttpStatusCode::OK,
        Json(serde_json::json!({ "shuttingDown": true })),
    )
}

/// Sessions list handler
async fn sessions_list(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let sessions = state.session_manager.list();
    let now = chrono::Utc::now();
    let session_infos: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            let session = s.read();
            let history = state.history_manager.get(&session.id);
            let msg_count = history
                .as_ref()
                .map(|h| h.read().messages.len())
                .unwrap_or(0);

            // Get last message preview
            let last_message_preview = history.as_ref().and_then(|h| {
                let msgs = h.read();
                msgs.messages
                    .iter()
                    .rev()
                    .find(|m| m.role == crate::types::Role::User)
                    .map(|m| {
                        let content = m.content.chars().take(50).collect::<String>();
                        if m.content.len() > 50 {
                            format!("{}...", content)
                        } else {
                            content
                        }
                    })
            });

            // Calculate duration since creation (in seconds)
            let duration_secs = (now - session.created_at).num_seconds();

            // Check if session is active (last active within 5 minutes)
            let is_active = (now - session.last_active).num_seconds() < 300;

            serde_json::json!({
                "id": session.id,
                "label": session.label,
                "kind": match &session.kind {
                    crate::gateway::session::SessionKind::Main => "main",
                    crate::gateway::session::SessionKind::Isolated => "isolated",
                    crate::gateway::session::SessionKind::Channel { channel } => {
                        return serde_json::json!({
                            "kind": "channel",
                            "channel": channel
                        });
                    }
                },
                "createdAt": session.created_at.to_rfc3339(),
                "lastActive": session.last_active.to_rfc3339(),
                "messageCount": msg_count,
                "durationSecs": duration_secs,
                "lastMessagePreview": last_message_preview,
                "isActive": is_active,
            })
        })
        .collect();

    Json(serde_json::json!({ "sessions": session_infos }))
}

/// Metrics response
#[derive(Serialize)]
pub struct MetricsResponse {
    pub system: SystemMetrics,
    pub endpoints: HashMap<String, EndpointMetricsResponse>,
}

/// Endpoint metrics response
#[derive(Serialize)]
pub struct EndpointMetricsResponse {
    pub requests: u64,
    pub avg_response_time_ms: f64,
    pub errors: u64,
}

/// Metrics handler
async fn metrics_handler(State(state): State<Arc<HttpState>>) -> Json<MetricsResponse> {
    // Update circuit breaker state from agent before returning metrics
    let cb_state = state.agent.circuit_breaker_state();
    let cb_state_str = match cb_state {
        CircuitState::Closed => "closed",
        CircuitState::Open => "open",
        CircuitState::HalfOpen => "half_open",
    };
    state.metrics.set_circuit_breaker_state(cb_state_str);

    let system = state.metrics.get_system_metrics();
    let endpoints = state.metrics.get_endpoint_metrics();

    let endpoint_responses: HashMap<String, EndpointMetricsResponse> = endpoints
        .into_iter()
        .map(|(k, v)| {
            let avg_response = if v.requests > 0 {
                v.total_response_time_ms / v.requests as f64
            } else {
                0.0
            };
            (
                k,
                EndpointMetricsResponse {
                    requests: v.requests,
                    avg_response_time_ms: avg_response,
                    errors: v.errors,
                },
            )
        })
        .collect();

    Json(MetricsResponse {
        system,
        endpoints: endpoint_responses,
    })
}

/// Rate limit check response
#[derive(Serialize)]
pub struct RateLimitCheckResponse {
    pub allowed: bool,
    pub remaining: u32,
    pub reset_in_seconds: u64,
}

/// Rate limit check handler
async fn rate_limit_check(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(client_id): axum::extract::Path<String>,
) -> Json<RateLimitCheckResponse> {
    let result = state.rate_limiter.check(&client_id);

    Json(RateLimitCheckResponse {
        allowed: result.allowed,
        remaining: result.remaining,
        reset_in_seconds: result.reset_in.as_secs(),
    })
}

/// Get memory info (Linux/macOS)
fn get_memory_info() -> Option<MemoryInfo> {
    #[cfg(unix)]
    {
        use std::fs;

        // Try to read from /proc/self/status on Linux
        if let Ok(content) = fs::read_to_string("/proc/self/status") {
            for line in content.lines() {
                if line.starts_with("VmRSS:") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        if let Ok(rss) = parts[1].parse::<u64>() {
                            return Some(MemoryInfo {
                                resident_set_kb: rss,
                            });
                        }
                    }
                }
            }
        }

        // On macOS, use ps command to get RSS in KB
        #[cfg(target_os = "macos")]
        {
            if let Ok(output) = std::process::Command::new("ps")
                .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                .output()
            {
                let rss = String::from_utf8_lossy(&output.stdout);
                if let Ok(rss_kb) = rss.trim().parse::<u64>() {
                    return Some(MemoryInfo {
                        resident_set_kb: rss_kb,
                    });
                }
            }
        }
    }

    None
}

// ============================================================================
// SSE Event Streaming
// ============================================================================

use std::time::Duration;

/// Query parameters for SSE events endpoint
#[derive(Deserialize)]
pub struct SseQueryParams {
    /// Optional session ID to filter events (only events for this session)
    pub session_id: Option<String>,
}

/// SSE event stream handler - streams real-time events to clients
async fn sse_events(
    State(state): State<Arc<HttpState>>,
    Query(params): Query<SseQueryParams>,
) -> Sse<impl futures_util::Stream<Item = Result<SseEvent, Infallible>>> {
    let mut receiver = state.event_emitter.subscribe();
    let session_filter = params.session_id;

    // Create a stream that:
    // 1. Sends an initial "connected" event
    // 2. Forwards all events from the event emitter
    // 3. Sends heartbeat events every 15 seconds to keep connection alive
    let stream = async_stream::stream! {
        // Send initial connected event
        let connected = SseEvent::default()
            .event("connected")
            .data(serde_json::json!({
                "message": "Connected to TinyClaw event stream",
                "filter": session_filter,
            }).to_string());
        yield Ok(connected);

        let heartbeat_interval = Duration::from_secs(15);
        let mut heartbeat_timer = tokio::time::interval(heartbeat_interval);
        heartbeat_timer.tick().await; // Skip first immediate tick

        loop {
            tokio::select! {
                // Event received from emitter
                event_result = receiver.recv() => {
                    match event_result {
                        Ok(event) => {
                            // Apply session filter if specified
                            let should_emit = if let Some(ref filter) = session_filter {
                                match &event {
                                    Event::TurnStarted { session_id, .. } => session_id == filter,
                                    Event::TurnThinking { session_id, .. } => session_id == filter,
                                    Event::TurnEnded { session_id, .. } => session_id == filter,
                                    Event::TurnUsage { session_id, .. } => session_id == filter,
                                    Event::ContextSummarized { session_id, .. } => session_id == filter,
                                    Event::TurnCancelled { session_id, .. } => session_id == filter,
                                    Event::AssistantText { session_id, .. } => session_id == filter,
                                    Event::AssistantPartial { session_id, .. } => session_id == filter,
                                    Event::AssistantToolUse { session_id, .. } => session_id == filter,
                                    Event::ActionPlanPreview { session_id, .. } => session_id == filter,
                                    Event::ToolResult { session_id, .. } => session_id == filter,
                                    Event::TurnLogUpdated { session_id, .. } => session_id == filter,
                                    Event::TurnLogCompleted { session_id, .. } => session_id == filter,
                                    Event::SessionCreated { session_id, .. } => session_id == filter,
                                    Event::SessionEnded { session_id, .. } => session_id == filter,
                                    Event::Error { session_id, .. } => session_id == filter,
                                    // Status, Heartbeat, and Task events are always broadcast
                                    Event::Status { .. } | Event::Heartbeat { .. } => true,
                                    Event::TaskCreated { .. } | Event::TaskStarted { .. } => true,
                                    Event::TaskProgress { .. } | Event::TaskCompleted { .. } => true,
                                    Event::TaskFailed { .. } | Event::TaskCancelled { .. } => true,
                                    Event::ScheduledTaskCreated { .. } => true,
                                    Event::ScheduledTaskFired { .. } => true,
                                    Event::ScheduledTaskFailed { .. } => true,
                                    Event::ScheduledTaskUpdated { .. } => true,
                                    Event::ScheduledTaskDeleted { .. } => true,
                                    Event::SuggestionGenerated { session_id, .. } => session_id == filter,
                                    Event::SuggestionAccepted { session_id, .. } => session_id == filter,
                                    Event::SuggestionDismissed { session_id, .. } => session_id == filter,
                                    // Action confirmation events - apply session filter
                                    Event::ActionPlanConfirm { session_id, .. } => session_id == filter,
                                    Event::ActionDenied { session_id, .. } => session_id == filter,
                                    Event::SelfEvaluation { session_id, .. } => session_id == filter,
                                    Event::SessionQuality { session_id, .. } => session_id == filter,
                                    Event::SkillRecommended { session_id, .. } => session_id == filter,
                                    // Execution safety events - apply session filter
                                    Event::ExecutionSafetyWarning { session_id, .. } => session_id == filter,
                                    Event::ExecutionSafetyHalted { session_id, .. } => session_id == filter,
                                    // Performance insights - apply session filter
                                    Event::PerformanceInsights { session_id, .. } => session_id == filter,
                                    // Context health - apply session filter
                                    Event::ContextHealth { session_id, .. } => session_id == filter,
                                    Event::UrgentContextAdvice { session_id, .. } => session_id == filter,
                                    // Turn summary - apply session filter
                                    Event::TurnSummary { session_id, .. } => session_id == filter,
                                    // Feedback trend - apply session filter
                                    Event::FeedbackTrend { session_id, .. } => session_id == filter,
                                    // Skill tracker - apply session filter
                                    Event::SkillTrackerEffectiveness { session_id, .. } => session_id == filter,
                                    // Proactive alert - apply session filter (session_id is optional)
                                    Event::ProactiveAlert { session_id, .. } => {
                                        session_id.as_ref().is_none_or(|sid| sid == filter)
                                    }
                                }
                            } else {
                                // No filter - emit all events
                                true
                            };

                            if should_emit {
                                let event_name = match &event {
                                    Event::TurnStarted { .. } => "turn.started",
                                    Event::TurnThinking { .. } => "turn.thinking",
                                    Event::TurnEnded { .. } => "turn.ended",
                                    Event::TurnUsage { .. } => "turn.usage",
                                    Event::ContextSummarized { .. } => "context.summarized",
                                    Event::TurnCancelled { .. } => "turn.cancelled",
                                    Event::AssistantText { .. } => "assistant.text",
                                    Event::AssistantPartial { .. } => "assistant.partial",
                                    Event::AssistantToolUse { .. } => "assistant.tool_use",
                                    Event::ActionPlanPreview { .. } => "action.plan_preview",
                                    Event::ToolResult { .. } => "tool_result",
                                    Event::TurnLogUpdated { .. } => "turn.log_updated",
                                    Event::TurnLogCompleted { .. } => "turn.log_completed",
                                    Event::SessionCreated { .. } => "session.created",
                                    Event::SessionEnded { .. } => "session.ended",
                                    Event::TaskCreated { .. } => "task.created",
                                    Event::TaskStarted { .. } => "task.started",
                                    Event::TaskProgress { .. } => "task.progress",
                                    Event::TaskCompleted { .. } => "task.completed",
                                    Event::TaskFailed { .. } => "task.failed",
                                    Event::TaskCancelled { .. } => "task.cancelled",
                                    Event::ScheduledTaskCreated { .. } => "scheduled.created",
                                    Event::ScheduledTaskFired { .. } => "scheduled.fired",
                                    Event::ScheduledTaskFailed { .. } => "scheduled.failed",
                                    Event::ScheduledTaskUpdated { .. } => "scheduled.updated",
                                    Event::ScheduledTaskDeleted { .. } => "scheduled.deleted",
                                    Event::SuggestionGenerated { .. } => "suggestion.generated",
                                    Event::SuggestionAccepted { .. } => "suggestion.accepted",
                                    Event::SuggestionDismissed { .. } => "suggestion.dismissed",
                                    Event::ActionPlanConfirm { .. } => "action.plan_confirm",
                                    Event::ActionDenied { .. } => "action.denied",
                                    Event::SelfEvaluation { .. } => "agent.self_evaluation",
                                    Event::SessionQuality { .. } => "session.quality",
                                    Event::SkillRecommended { .. } => "skill.recommended",
                                    Event::Error { .. } => "error",
                                    Event::Status { .. } => "status",
                                    Event::Heartbeat { .. } => "heartbeat",
                                    // Execution safety events
                                    Event::ExecutionSafetyWarning { .. } => "execution.warning",
                                    Event::ExecutionSafetyHalted { .. } => "execution.halted",
                                    // Performance insights events
                                    Event::PerformanceInsights { .. } => "agent.performance_insights",
                                    // Context health events
                                    Event::ContextHealth { .. } => "context.health",
                                    Event::UrgentContextAdvice { .. } => "context.urgent_advice",
                                    // Turn summary events
                                    Event::TurnSummary { .. } => "turn.summary",
                                    // Feedback trend events
                                    Event::FeedbackTrend { .. } => "feedback.trend",
                                    // Skill tracker events
                                    Event::SkillTrackerEffectiveness { .. } => "skill.tracker",
                                    // Proactive alert events
                                    Event::ProactiveAlert { .. } => "agent.alert",
                                };

                                let event = SseEvent::default()
                                    .event(event_name)
                                    .data(serde_json::to_string(&event).unwrap_or_default());
                                yield Ok(event);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            // Receiver lagged behind, skip this event
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            // Channel closed, end stream
                            break;
                        }
                    }
                }
                // Heartbeat timer
                _ = heartbeat_timer.tick() => {
                    let heartbeat = SseEvent::default()
                        .event("heartbeat")
                        .data(serde_json::json!({
                            "timestamp": chrono::Utc::now().timestamp(),
                        }).to_string());
                    yield Ok(heartbeat);
                }
            }
        }
    };

    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

/// Same-origin WebSocket endpoint for the admin UI chat.
///
/// The standalone gateway WS server binds to a loopback port that is not
/// reachable from the browser when the app is published behind the fnOS
/// launcher/gateway. This endpoint upgrades on the HTTP server's own port so
/// the browser connects to the exact same host/port it loaded admin.html from.
/// It dispatches the very same JSON-RPC methods via `handle_request`.
pub async fn ws_chat_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<HttpState>>,
) -> axum::response::Response {
    let ctx = state.ws_ctx.clone();
    ws.on_upgrade(move |socket| serve_chat_socket(socket, ctx))
}

/// Outgoing WebSocket frame from handler tasks to the writer task.
enum WsOut {
    Text(String),
    Pong(Vec<u8>),
}

async fn serve_chat_socket(socket: WebSocket, ctx: crate::gateway::messages::HandlerContext) {
    info!("Chat WS client connected (same-origin /api/ws)");

    // Split the socket into independent reader/writer halves. Each JSON-RPC
    // request runs in its own task so a long-running agent.turn waiting for
    // approval does NOT block reading the session.confirm_action reply.
    let (mut ws_writer, mut ws_reader) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsOut>();

    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let msg = match frame {
                WsOut::Text(t) => WsMessage::Text(t.into()),
                WsOut::Pong(d) => WsMessage::Pong(d.into()),
            };
            if ws_writer.send(msg).await.is_err() {
                break;
            }
        }
    });

    while let Some(msg) = ws_reader.next().await {
        match msg {
            Ok(WsMessage::Text(text)) => {
                let tx = tx.clone();
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    let parsed: std::result::Result<Request, _> = serde_json::from_str(&text);
                    let out = match parsed {
                        Ok(request) => match handle_request(&ctx, request).await {
                            Some(response) => serde_json::to_string(&response)
                                .ok()
                                .map(WsOut::Text),
                            None => None,
                        },
                        Err(e) => serde_json::to_string(&serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": null,
                            "error": { "code": -32700, "message": format!("Invalid JSON: {}", e) }
                        })).ok().map(WsOut::Text),
                    };
                    if let Some(frame) = out {
                        let _ = tx.send(frame);
                    }
                });
            }
            Ok(WsMessage::Ping(data)) => {
                let _ = tx.send(WsOut::Pong(data.to_vec()));
            }
            Ok(WsMessage::Close(_)) | Err(_) => break,
            Ok(_) => { /* ignore binary / pong */ }
        }
    }

    drop(tx);
    let _ = writer.await;
    info!("Chat WS client disconnected");
}

/// Create the router with static files and API routes
pub fn create_router(state: Arc<HttpState>, static_dir: &str) -> Router {
    let metrics_collector = state.metrics.clone();

    Router::new()
        .nest_service("/admin", ServeDir::new(static_dir))
        .route("/", get(root_redirect))
        .route("/admin.html", get(root_redirect))
        .route("/health", get(health))
        .route("/api/status", get(status))
        .route("/api/ws", get(ws_chat_handler))
        .route("/api/connections", get(connections))
        .route("/api/metrics", get(metrics_handler))
        .route("/api/ratelimit/{client_id}", get(rate_limit_check))
        .route("/api/config", get(config_get))
        .route("/api/config", axum::routing::patch(config_patch))
        .route("/api/config", axum::routing::put(config_patch))
        .route("/api/config/reload", axum::routing::post(config_reload))
        .route("/api/providers", get(providers_list))
        .route("/api/models/fetch", axum::routing::post(models_fetch))
        .route("/api/shutdown", axum::routing::post(shutdown))
        .route("/api/sessions", get(sessions_list))
        .route("/api/sessions", post(session_create))
        .route("/api/sessions/{id}/messages", get(session_messages))
        .route("/api/sessions/{id}/export", get(session_export))
        .route("/api/sessions/{id}", axum::routing::delete(session_delete))
        .route("/api/sessions/{id}", axum::routing::patch(session_rename))
        .route("/api/sessions/{id}", axum::routing::put(session_rename))
        .route("/api/sessions/import", post(session_import))
        .route("/api/tools", get(tools_list))
        // Skill management API
        .route("/api/skills", get(skills_list))
        .route("/api/skills", post(skills_create))
        .route("/api/skills/{name}", get(skills_get))
        .route("/api/skills/{name}", axum::routing::put(skills_update))
        .route("/api/skills/{name}", axum::routing::delete(skills_delete))
        // Session skills API
        .route("/api/sessions/{session_id}/skills", get(session_skills_get))
        .route(
            "/api/sessions/{session_id}/skills",
            axum::routing::post(session_skills_set),
        )
        .route(
            "/api/sessions/{session_id}/skills/{skill_name}",
            axum::routing::put(session_skills_enable),
        )
        .route(
            "/api/sessions/{session_id}/skills/{skill_name}",
            axum::routing::delete(session_skills_disable),
        )
        // Skill recommendations API
        .route(
            "/api/sessions/{session_id}/skill-recommendations",
            get(skill_recommendations_get),
        )
        // Skill tracker API
        .route("/api/skills/tracker/report", get(skill_tracker_report))
        .route("/api/skills/tracker/summary", get(skill_tracker_summary))
        .route("/api/skills/tracker/{skill_name}", get(skill_tracker_stats))
        // Skill synergy API
        .route("/api/skills/synergy", get(skill_synergy_analysis))
        .route(
            "/api/skills/synergy/pair/{skill_a}/{skill_b}",
            get(skill_synergy_pair),
        )
        .route(
            "/api/skills/synergy/skill/{skill_name}",
            get(skill_synergy_for_skill),
        )
        // Scheduled task management API
        .route("/api/scheduled", get(scheduled_list))
        .route("/api/scheduled", post(scheduled_create))
        .route("/api/scheduled/{schedule_id}", get(scheduled_get))
        .route(
            "/api/scheduled/{schedule_id}/pause",
            axum::routing::post(scheduled_pause),
        )
        .route(
            "/api/scheduled/{schedule_id}/resume",
            axum::routing::post(scheduled_resume),
        )
        .route(
            "/api/scheduled/{schedule_id}",
            axum::routing::delete(scheduled_delete),
        )
        .route(
            "/api/scheduled/{schedule_id}/enable",
            axum::routing::post(scheduled_enable),
        )
        .route(
            "/api/scheduled/{schedule_id}/disable",
            axum::routing::post(scheduled_disable),
        )
        .route(
            "/api/scheduled/{schedule_id}/fire",
            axum::routing::post(scheduled_fire_now),
        )
        // User preferences API
        .route("/api/preferences", get(preferences_get))
        .route("/api/preferences", axum::routing::patch(preferences_update))
        .route("/api/preferences", axum::routing::put(preferences_update))
        // Session notes API
        .route("/api/sessions/{session_id}/notes", get(session_notes_list))
        .route("/api/sessions/{session_id}/notes", post(session_notes_add))
        .route(
            "/api/sessions/{session_id}/notes/{note_id}",
            axum::routing::put(session_notes_update),
        )
        .route(
            "/api/sessions/{session_id}/notes/{note_id}",
            axum::routing::delete(session_notes_delete),
        )
        // Session instructions API
        .route(
            "/api/sessions/{session_id}/instructions",
            get(session_instructions_get),
        )
        .route(
            "/api/sessions/{session_id}/instructions",
            axum::routing::put(session_instructions_set),
        )
        // Session profile API - metadata management
        .route(
            "/api/sessions/{session_id}/profile",
            get(session_profile_get),
        )
        .route(
            "/api/sessions/{session_id}/profile",
            axum::routing::put(session_profile_update),
        )
        .route(
            "/api/sessions/{session_id}/profile",
            axum::routing::delete(session_profile_delete),
        )
        .route("/api/sessions/profiles", get(session_profiles_list))
        // Session suggestions API
        .route(
            "/api/sessions/{session_id}/suggestions",
            get(suggestions_list),
        )
        .route(
            "/api/sessions/{session_id}/suggestions/{suggestion_id}/accept",
            axum::routing::post(suggestions_accept),
        )
        .route(
            "/api/sessions/{session_id}/suggestions/{suggestion_id}/dismiss",
            axum::routing::post(suggestions_dismiss),
        )
        // Memory API - long-term fact storage and retrieval
        .route("/api/memory", get(memory_list))
        .route("/api/memory/search", get(memory_search))
        .route("/api/memory", post(memory_add))
        .route("/api/memory/stats", get(memory_stats))
        .route(
            "/api/memory/{fact_id}",
            axum::routing::delete(memory_delete),
        )
        .route("/api/memory/category/{category}", get(memory_by_category))
        .route(
            "/api/memory/category/{category}",
            axum::routing::delete(memory_clear_category),
        )
        .route("/api/memory/session/{session_id}", get(memory_for_session))
        // Turn history API - agent turn tracking and analysis
        .route("/api/sessions/{session_id}/turns", get(turns_list))
        .route("/api/sessions/{session_id}/turns/{turn_id}", get(turns_get))
        .route("/api/turns/recent", get(turns_recent))
        .route("/api/turns/stats", get(turns_stats))
        .route("/api/turns/stats/period", get(turns_stats_period))
        .route("/api/turns/export", get(turns_export))
        // Turn feedback API - user feedback on agent responses
        .route("/api/feedback", post(feedback_submit))
        .route("/api/feedback/{turn_id}", get(feedback_get))
        .route(
            "/api/sessions/{session_id}/feedback",
            get(feedback_session_list),
        )
        .route(
            "/api/sessions/{session_id}/feedback/summary",
            get(feedback_session_summary),
        )
        .route("/api/feedback/stats", get(feedback_global_stats))
        .route("/api/feedback/trends", get(feedback_trend_analysis))
        // Proactive alerts API - agent proactive notifications
        .route("/api/alerts", get(alerts_list))
        .route("/api/alerts/stats", get(alerts_stats))
        .route(
            "/api/alerts/{alert_id}/acknowledge",
            axum::routing::post(alerts_acknowledge),
        )
        .route(
            "/api/alerts/{alert_id}",
            axum::routing::delete(alerts_delete),
        )
        .route("/api/alerts", axum::routing::delete(alerts_clear))
        .route("/api/alerts/rules", get(alerts_rules_get))
        .route(
            "/api/alerts/rules/{category}/{rule_name}",
            axum::routing::patch(alerts_rules_update),
        )
        .route(
            "/api/alerts/rules/{category}/{rule_name}",
            axum::routing::put(alerts_rules_update),
        )
        // Session accomplishments API - track what was accomplished
        .route(
            "/api/sessions/{session_id}/accomplishments",
            get(session_accomplishments_list),
        )
        .route(
            "/api/sessions/{session_id}/accomplishments",
            axum::routing::delete(session_accomplishments_clear),
        )
        .route(
            "/api/sessions/{session_id}/accomplishments/summary",
            get(session_accomplishments_summary),
        )
        .route(
            "/api/accomplishments/sessions",
            get(session_accomplishments_sessions_list),
        )
        // Tool performance statistics
        .route("/api/tools/stats", get(tool_stats))
        // Tool pattern learning API - learn from turn history
        .route("/api/pattern/analysis", get(pattern_analysis))
        .route("/api/pattern/learn", post(pattern_learn))
        .route("/api/pattern/tool/{tool_name}", get(pattern_tool_stats))
        .route(
            "/api/pattern/suggestions/{current_tools}",
            get(pattern_suggestions),
        )
        .route("/api/pattern/tips", get(pattern_tips))
        .route(
            "/api/pattern/tool/{tool_name}/patterns",
            get(pattern_by_tool),
        )
        // Self-evaluation API - agent performance self-assessment
        .route("/api/evaluations/recent", get(evaluations_recent))
        .route("/api/evaluations/stats", get(evaluations_stats))
        .route(
            "/api/evaluations/session/{session_id}",
            get(evaluations_for_session),
        )
        .route("/api/evaluations/turn/{turn_id}", get(evaluation_for_turn))
        // Session quality API - session-level quality analysis
        .route(
            "/api/sessions/{session_id}/quality",
            get(session_quality_get),
        )
        .route(
            "/api/sessions/{session_id}/quality",
            axum::routing::delete(session_quality_invalidate),
        )
        .route("/api/sessions/quality/list", get(session_quality_list))
        // Performance insights API - actionable agent improvement recommendations
        .route("/api/performance/insights", get(performance_insights))
        // Conversation summary API - transient conversation state tracking
        .route(
            "/api/sessions/{session_id}/conversation-summary",
            get(conversation_summary_get),
        )
        // Summarizer config and history API
        .route("/api/summarizer/config", get(summarizer_config_get))
        .route(
            "/api/summarizer/config",
            axum::routing::patch(summarizer_config_update),
        )
        .route(
            "/api/summarizer/config",
            axum::routing::put(summarizer_config_update),
        )
        .route("/api/summarizer/history", get(summarizer_history_list))
        .route("/api/summarizer/stats", get(summarizer_stats))
        .route(
            "/api/summarizer/session/{session_id}",
            get(summarizer_history_session),
        )
        // Context health API
        .route("/api/context/health", get(context_health_get))
        .route(
            "/api/context/health/reset",
            axum::routing::post(context_health_reset),
        )
        // Context advisor API
        .route(
            "/api/context/advisor/{session_id}",
            get(context_advisor_get),
        )
        .route(
            "/api/context/advisor/{session_id}/reset",
            axum::routing::post(context_advisor_reset),
        )
        // Execution safety API
        .route("/api/safety/stats", get(safety_stats))
        .route(
            "/api/safety/session/{session_id}",
            get(safety_session_state),
        )
        .route("/api/safety/config", get(safety_config_get))
        .route(
            "/api/safety/config",
            axum::routing::patch(safety_config_update),
        )
        .route(
            "/api/safety/config",
            axum::routing::put(safety_config_update),
        )
        // SSE event stream for real-time feedback
        .route("/api/events", get(sse_events))
        .fallback_service(ServeDir::new(static_dir))
        .layer(axum::middleware::from_fn(
            move |req: http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let metrics = metrics_collector.clone();
                Box::pin(async move {
                    let start = std::time::Instant::now();
                    let method = req.method().to_string();
                    let path = req.uri().path().to_string();

                    // Call the next middleware/handler
                    let response = next.run(req).await;

                    // Record metrics
                    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                    let endpoint = format!("{} {}", method, path);

                    // Check if response is an error (5xx)
                    let is_error = response.status().is_server_error();

                    metrics.record_request(&endpoint, elapsed_ms, is_error);

                    response
                })
            },
        ))
        .with_state(state)
}

/// Root path redirect to admin
async fn root_redirect() -> axum::response::Redirect {
    axum::response::Redirect::to("/admin/admin.html")
}

/// Session messages handler
async fn session_messages(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let messages = if let Some(history) = state.history_manager.get(&session_id) {
        let history = history.read();
        history
            .messages
            .iter()
            .map(|m| {
                serde_json::json!({
                    "role": format!("{:?}", m.role).to_lowercase(),
                    "content": m.content,
                    "timestamp": m.timestamp.to_rfc3339(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    Json(serde_json::json!({ "messages": messages, "sessionId": session_id }))
}

/// Session create request
#[derive(Deserialize)]
pub struct SessionCreateRequest {
    pub label: Option<String>,
}

/// Session create response
#[derive(Serialize)]
pub struct SessionCreateResponse {
    pub success: bool,
    pub session_id: String,
    pub label: Option<String>,
    pub kind: String,
    pub error: Option<String>,
}

/// Session create handler - create a new isolated session
async fn session_create(
    State(state): State<Arc<HttpState>>,
    Json(request): Json<SessionCreateRequest>,
) -> (HttpStatusCode, Json<SessionCreateResponse>) {
    use crate::gateway::session::{Session, SessionKind};

    // Create new isolated session
    let mut session = Session::new(SessionKind::Isolated);
    if let Some(ref label) = request.label {
        session = session.with_label(label);
    }

    let session_id = session.id.clone();
    let label = session.label.clone();

    // Register session with session manager
    state.session_manager.create(session);

    // Ensure history manager has an entry for this session
    let _ = state.history_manager.get_or_create(&session_id);

    info!("HTTP: Created session: {}", session_id);

    (
        HttpStatusCode::CREATED,
        Json(SessionCreateResponse {
            success: true,
            session_id,
            label,
            kind: "isolated".to_string(),
            error: None,
        }),
    )
}

/// Tools list response
#[derive(Serialize)]
pub struct ToolsListResponse {
    pub tools: Vec<ToolInfo>,
}

/// Tool info
#[derive(Serialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// Tools list handler
async fn tools_list(State(state): State<Arc<HttpState>>) -> Json<ToolsListResponse> {
    let tools = state.agent.list_tools();
    let tool_infos: Vec<ToolInfo> = tools
        .into_iter()
        .map(|t| ToolInfo {
            name: t.name,
            description: t.description,
            input_schema: t.input_schema,
        })
        .collect();

    Json(ToolsListResponse { tools: tool_infos })
}

// ============================================================================
// Skill API Handlers
// ============================================================================

/// Skills list response
#[derive(Serialize)]
pub struct SkillsListResponse {
    pub skills: Vec<SkillInfo>,
}

/// Skill info for API responses
#[derive(Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub tool_names: Vec<String>,
    #[serde(default)]
    pub enabled_by_default: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Task templates offered by this skill
    #[serde(default)]
    pub templates: Vec<crate::agent::skill::SkillTemplate>,
}

/// Skills list handler - returns all available skills
async fn skills_list(State(state): State<Arc<HttpState>>) -> Json<SkillsListResponse> {
    let skills = state.skill_registry.list();
    let skill_infos: Vec<SkillInfo> = skills
        .into_iter()
        .map(|s| SkillInfo {
            name: s.name,
            description: s.description,
            instructions: s.instructions,
            tool_names: s.tool_names,
            enabled_by_default: s.enabled_by_default,
            tags: s.tags,
            templates: s.templates,
        })
        .collect();

    Json(SkillsListResponse {
        skills: skill_infos,
    })
}

/// Get a specific skill by name
async fn skills_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    if let Some(skill) = state.skill_registry.get(&name) {
        let info = SkillInfo {
            name: skill.name,
            description: skill.description,
            instructions: skill.instructions,
            tool_names: skill.tool_names,
            enabled_by_default: skill.enabled_by_default,
            tags: skill.tags,
            templates: skill.templates,
        };
        (
            HttpStatusCode::OK,
            Json(serde_json::to_value(info).unwrap()),
        )
    } else {
        (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "Skill not found"
            })),
        )
    }
}

/// Create a new skill
async fn skills_create(
    State(state): State<Arc<HttpState>>,
    Json(skill): Json<SkillInfo>,
) -> Result<Json<serde_json::Value>, HttpStatusCode> {
    // Check if skill already exists
    if state.skill_registry.exists(&skill.name) {
        return Err(HttpStatusCode::CONFLICT);
    }

    let new_skill = crate::agent::Skill::new(
        skill.name.clone(),
        skill.description.clone(),
        skill.instructions.clone(),
    )
    .with_tools(skill.tool_names.iter().cloned())
    .with_default_enabled(skill.enabled_by_default)
    .with_tags(skill.tags.iter().cloned())
    .with_templates(skill.templates.into_iter());

    state.skill_registry.register(new_skill);

    Ok(Json(serde_json::json!({
        "success": true,
        "name": skill.name
    })))
}

/// Update an existing skill
async fn skills_update(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(skill_info): Json<SkillInfo>,
) -> Result<Json<serde_json::Value>, HttpStatusCode> {
    if !state.skill_registry.exists(&name) {
        return Err(HttpStatusCode::NOT_FOUND);
    }

    let updated_skill = crate::agent::Skill::new(
        skill_info.name.clone(),
        skill_info.description.clone(),
        skill_info.instructions.clone(),
    )
    .with_tools(skill_info.tool_names.iter().cloned())
    .with_default_enabled(skill_info.enabled_by_default)
    .with_tags(skill_info.tags.iter().cloned())
    .with_templates(skill_info.templates.into_iter());

    if state.skill_registry.update(&updated_skill) {
        Ok(Json(serde_json::json!({
            "success": true,
            "name": skill_info.name
        })))
    } else {
        Err(HttpStatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// Delete a skill
async fn skills_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    if state.skill_registry.unregister(&name).is_some() {
        // Also remove from all sessions
        state.skill_manager.remove_skill_from_all(&name);
        (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true
            })),
        )
    } else {
        (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "Skill not found"
            })),
        )
    }
}

/// Session skills response
#[derive(Serialize)]
pub struct SessionSkillsResponse {
    pub session_id: String,
    pub active_skills: Vec<String>,
    pub available_skills: Vec<String>,
}

/// Get active skills for a session
async fn session_skills_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<SessionSkillsResponse> {
    let active = state.skill_manager.get_active_skills(&session_id);
    let available: Vec<String> = state
        .skill_registry
        .list()
        .into_iter()
        .map(|s| s.name)
        .collect();

    Json(SessionSkillsResponse {
        session_id,
        active_skills: active,
        available_skills: available,
    })
}

/// Enable a skill for a session
async fn session_skills_enable(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, skill_name)): axum::extract::Path<(String, String)>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    if state.skill_manager.enable_skill(&session_id, &skill_name) {
        (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "skill": skill_name,
                "session": session_id
            })),
        )
    } else {
        (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "Skill not found"
            })),
        )
    }
}

/// Disable a skill for a session
async fn session_skills_disable(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, skill_name)): axum::extract::Path<(String, String)>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    state.skill_manager.disable_skill(&session_id, &skill_name);
    (
        HttpStatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "skill": skill_name,
            "session": session_id
        })),
    )
}

/// Set all active skills for a session
async fn session_skills_set(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(skills): Json<Vec<String>>,
) -> Json<serde_json::Value> {
    state
        .skill_manager
        .set_active_skills(&session_id, skills.clone());
    Json(serde_json::json!({
        "success": true,
        "session": session_id,
        "active_skills": skills
    }))
}

/// Get skill recommendations for a session based on conversation history
async fn skill_recommendations_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    use crate::agent::SkillRecommender;

    // Get conversation history for the session
    let history_tuples: Vec<(String, String)> = state
        .history_manager
        .get(&session_id)
        .map(|h| {
            h.read()
                .get_messages()
                .iter()
                .map(|m| {
                    let role = match m.role {
                        crate::types::Role::User => "user",
                        crate::types::Role::Assistant => "assistant",
                        crate::types::Role::System => "system",
                        crate::types::Role::Tool => "tool",
                    };
                    (role.to_string(), m.content.clone())
                })
                .collect()
        })
        .unwrap_or_default();

    // Get currently enabled skills for context
    let enabled_skills = state.skill_manager.get_active_skills(&session_id);

    // Create recommender and generate recommendations
    let registry = state.skill_manager.skill_registry();
    let recommender = SkillRecommender::new(registry);
    let recommendations = recommender.recommend_skills(&history_tuples, &enabled_skills);

    Json(serde_json::json!({
        "session_id": session_id,
        "recommendations": recommendations,
        "count": recommendations.len()
    }))
}

// Skill tracker handlers

/// Get skill effectiveness report
async fn skill_tracker_report(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let report = state.skill_tracker.generate_effectiveness_report();
    Json(serde_json::json!({
        "skill_stats": report.skill_stats,
        "insights": report.insights,
        "most_effective_skill": report.most_effective_skill,
        "least_effective_skill": report.least_effective_skill,
        "synergistic_pairs": report.synergistic_pairs,
        "total_turns_tracked": report.total_turns_tracked,
        "generated_at": report.generated_at.to_rfc3339()
    }))
}

/// Get skill tracker summary
async fn skill_tracker_summary(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let summary = state.skill_tracker.get_summary();
    Json(serde_json::json!({
        "total_skills_tracked": summary.total_skills_tracked,
        "total_activations": summary.total_activations,
        "total_turns_tracked": summary.total_turns_tracked
    }))
}

/// Get statistics for a specific skill
async fn skill_tracker_stats(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(skill_name): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    match state.skill_tracker.get_skill_stats(&skill_name) {
        Some(stats) => Json(serde_json::json!({
            "skill_name": stats.skill_name,
            "activation_count": stats.activation_count,
            "success_count": stats.success_count,
            "failure_count": stats.failure_count,
            "success_rate": stats.success_rate,
            "accomplishment_count": stats.accomplishment_count,
            "avg_quality_score": stats.avg_quality_score,
            "often_co_occurs_with": stats.often_co_occurs_with,
            "last_seen": stats.last_seen.map(|t| t.to_rfc3339()),
            "first_seen": stats.first_seen.map(|t| t.to_rfc3339())
        })),
        None => Json(serde_json::json!({
            "error": "Skill not found",
            "skill_name": skill_name
        })),
    }
}

// Skill synergy handlers

/// Get complete skill synergy analysis
async fn skill_synergy_analysis(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let analysis = state.skill_synergy.generate_analysis();
    Json(serde_json::json!({
        "pair_scores": analysis.pair_scores.iter().map(|s| {
            serde_json::json!({
                "skill_a": s.skill_a,
                "skill_b": s.skill_b,
                "score": s.score,
                "pattern": format!("{:?}", s.pattern),
                "pattern_emoji": s.pattern.emoji(),
                "combined_success_rate": s.combined_success_rate,
                "expected_success_rate": s.expected_success_rate,
                "lift": s.lift,
                "confidence": s.confidence,
                "co_occurrences": s.co_occurrences
            })
        }).collect::<Vec<_>>(),
        "insights": analysis.insights.iter().map(|i| {
            serde_json::json!({
                "skill_a": i.skill_a,
                "skill_b": i.skill_b,
                "pattern": format!("{:?}", i.pattern),
                "pattern_emoji": i.pattern.emoji(),
                "score": i.score,
                "description": i.description,
                "recommendation": i.recommendation
            })
        }).collect::<Vec<_>>(),
        "synergistic_pairs": analysis.synergistic_pairs.iter().map(|s| {
            serde_json::json!({
                "skill_a": s.skill_a,
                "skill_b": s.skill_b,
                "score": s.score,
                "pattern": format!("{:?}", s.pattern),
                "confidence": s.confidence
            })
        }).collect::<Vec<_>>(),
        "antagonistic_pairs": analysis.antagonistic_pairs.iter().map(|s| {
            serde_json::json!({
                "skill_a": s.skill_a,
                "skill_b": s.skill_b,
                "score": s.score,
                "pattern": format!("{:?}", s.pattern),
                "confidence": s.confidence
            })
        }).collect::<Vec<_>>(),
        "recommendations": analysis.recommendations.iter().map(|r| {
            serde_json::json!({
                "primary_skill": r.primary_skill,
                "secondary_skills": r.secondary_skills,
                "reason": r.reason,
                "expected_improvement": r.expected_improvement,
                "confidence": r.confidence
            })
        }).collect::<Vec<_>>(),
        "total_pairs_analyzed": analysis.total_pairs_analyzed,
        "high_confidence_count": analysis.high_confidence_count,
        "generated_at": analysis.generated_at.to_rfc3339()
    }))
}

/// Get synergy score for a specific skill pair
async fn skill_synergy_pair(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((skill_a, skill_b)): axum::extract::Path<(String, String)>,
) -> Json<serde_json::Value> {
    match state.skill_synergy.get_pair_synergy(&skill_a, &skill_b) {
        Some(score) => Json(serde_json::json!({
            "skill_a": score.skill_a,
            "skill_b": score.skill_b,
            "score": score.score,
            "pattern": format!("{:?}", score.pattern),
            "pattern_emoji": score.pattern.emoji(),
            "pattern_description": score.pattern.description(),
            "combined_success_rate": score.combined_success_rate,
            "expected_success_rate": score.expected_success_rate,
            "lift": score.lift,
            "confidence": score.confidence,
            "co_occurrences": score.co_occurrences
        })),
        None => Json(serde_json::json!({
            "error": "Skill pair not found or insufficient data",
            "skill_a": skill_a,
            "skill_b": skill_b
        })),
    }
}

/// Get synergy summary for a specific skill
async fn skill_synergy_for_skill(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(skill_name): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    match state.skill_synergy.get_skill_synergy_summary(&skill_name) {
        Some(summary) => Json(serde_json::json!({
            "skill_name": summary.skill_name,
            "best_partner": summary.best_partner,
            "best_synergy_score": summary.best_synergy_score,
            "worst_partner": summary.worst_partner,
            "worst_synergy_score": summary.worst_synergy_score,
            "avg_synergy_score": summary.avg_synergy_score,
            "positive_partners": summary.positive_partners,
            "negative_partners": summary.negative_partners
        })),
        None => Json(serde_json::json!({
            "error": "No synergy data found for skill",
            "skill_name": skill_name
        })),
    }
}

// Scheduled task management handlers

use crate::agent::scheduled_task::{ScheduleType, ScheduledTaskSummary};

/// List all scheduled tasks
async fn scheduled_list(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let schedules = state.scheduler.list();
    Json(serde_json::json!({
        "schedules": schedules
    }))
}

/// Create a new scheduled task
async fn scheduled_create(
    State(state): State<Arc<HttpState>>,
    Json(params): Json<serde_json::Value>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    let name = match params.get("name").and_then(|v| v.as_str()) {
        Some(n) => n.to_string(),
        None => {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "name is required"})),
            )
        }
    };
    let schedule_type = match params.get("schedule_type").and_then(|v| v.as_str()) {
        Some("cron") => ScheduleType::Cron,
        Some("interval") => ScheduleType::Interval,
        _ => {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "schedule_type must be 'cron' or 'interval'"})),
            )
        }
    };
    let task_description = match params.get("task_description").and_then(|v| v.as_str()) {
        Some(d) => d.to_string(),
        None => {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "task_description is required"})),
            )
        }
    };
    let session_id = match params.get("session_id").and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "session_id is required"})),
            )
        }
    };

    let result = match schedule_type {
        ScheduleType::Cron => {
            let cron_expr = match params.get("cron_expression").and_then(|v| v.as_str()) {
                Some(e) => e.to_string(),
                None => {
                    return (
                        HttpStatusCode::BAD_REQUEST,
                        Json(
                            serde_json::json!({"error": "cron_expression is required for cron schedule"}),
                        ),
                    )
                }
            };
            state
                .scheduler
                .add_cron(name, cron_expr, task_description, session_id)
        }
        ScheduleType::Interval => {
            let interval = match params.get("interval_seconds").and_then(|v| v.as_u64()) {
                Some(i) => i,
                None => {
                    return (
                        HttpStatusCode::BAD_REQUEST,
                        Json(
                            serde_json::json!({"error": "interval_seconds is required for interval schedule"}),
                        ),
                    )
                }
            };
            Ok(state
                .scheduler
                .add_interval(name, interval, task_description, session_id))
        }
    };

    match result {
        Ok(handle) => {
            let st = handle.read();
            let summary = ScheduledTaskSummary::from(&*st);
            (
                HttpStatusCode::CREATED,
                Json(serde_json::json!({
                    "schedule": summary
                })),
            )
        }
        Err(e) => (
            HttpStatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e})),
        ),
    }
}

/// Get a scheduled task by ID
async fn scheduled_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.get(&schedule_id) {
        Some(handle) => {
            let st = handle.read();
            let summary = ScheduledTaskSummary::from(&*st);
            (
                HttpStatusCode::OK,
                Json(serde_json::json!({
                    "schedule": summary
                })),
            )
        }
        None => (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "Schedule not found"
            })),
        ),
    }
}

/// Pause a scheduled task
async fn scheduled_pause(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.pause(&schedule_id) {
        Ok(()) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "schedule_id": schedule_id
            })),
        ),
        Err(e) => (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": e
            })),
        ),
    }
}

/// Resume a paused scheduled task
async fn scheduled_resume(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.resume(&schedule_id) {
        Ok(()) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "schedule_id": schedule_id
            })),
        ),
        Err(e) => (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": e
            })),
        ),
    }
}

/// Delete a scheduled task
async fn scheduled_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    let removed = state.scheduler.delete(&schedule_id);
    (
        HttpStatusCode::OK,
        Json(serde_json::json!({
            "success": removed.is_some(),
            "schedule_id": schedule_id
        })),
    )
}

/// Enable a scheduled task
async fn scheduled_enable(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.enable(&schedule_id) {
        Ok(()) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "schedule_id": schedule_id
            })),
        ),
        Err(e) => (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": e
            })),
        ),
    }
}

/// Disable a scheduled task
async fn scheduled_disable(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.disable(&schedule_id) {
        Ok(()) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "schedule_id": schedule_id
            })),
        ),
        Err(e) => (
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": e
            })),
        ),
    }
}

/// Fire a scheduled task immediately
async fn scheduled_fire_now(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(schedule_id): axum::extract::Path<String>,
) -> (HttpStatusCode, Json<serde_json::Value>) {
    match state.scheduler.fire_now(&schedule_id).await {
        Ok(()) => (
            HttpStatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "schedule_id": schedule_id
            })),
        ),
        Err(e) => (
            HttpStatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": e
            })),
        ),
    }
}

// ============================================================================
// User Preferences API Handlers
// ============================================================================

/// Get user preferences
async fn preferences_get(State(state): State<Arc<HttpState>>) -> Json<UserPreferences> {
    Json(state.preferences.get())
}

/// Update user preferences (partial update)
async fn preferences_update(
    State(state): State<Arc<HttpState>>,
    Json(update): Json<UserPreferencesUpdate>,
) -> Json<UserPreferences> {
    state.preferences.update(update);
    Json(state.preferences.get())
}

// ============================================================================
// Session Notes API Handlers
// ============================================================================

/// List all notes for a session
async fn session_notes_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let notes = state.session_notes.list_summaries(&session_id);
    Json(serde_json::json!({
        "sessionId": session_id,
        "notes": notes,
        "count": notes.len(),
    }))
}

/// Add a note to a session
async fn session_notes_add(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (HttpStatusCode, Json<serde_json::Value>)> {
    let content = payload
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "content required"})),
            )
        })?;

    let note = state.session_notes.add(&session_id, content);

    Ok(Json(serde_json::json!({
        "note": note,
        "success": true,
    })))
}

/// Update a note
async fn session_notes_update(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, note_id)): axum::extract::Path<(String, String)>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (HttpStatusCode, Json<serde_json::Value>)> {
    let update = SessionNoteUpdate {
        content: payload
            .get("content")
            .and_then(|v| v.as_str())
            .map(String::from),
        pinned: payload.get("pinned").and_then(|v| v.as_bool()),
        tags: payload.get("tags").and_then(|v| {
            v.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
        }),
    };

    match state.session_notes.update(&session_id, &note_id, update) {
        Some(note) => Ok(Json(serde_json::json!({
            "note": note,
            "success": true,
        }))),
        None => Err((
            HttpStatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "Note not found"})),
        )),
    }
}

/// Delete a note
async fn session_notes_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, note_id)): axum::extract::Path<(String, String)>,
) -> Json<serde_json::Value> {
    let deleted = state.session_notes.delete(&session_id, &note_id);
    Json(serde_json::json!({
        "success": deleted,
        "sessionId": session_id,
        "noteId": note_id,
    }))
}

/// Get session instructions
async fn session_instructions_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let instructions = state.session_manager.get_instructions(&session_id);
    Json(serde_json::json!({
        "sessionId": session_id,
        "instructions": instructions,
    }))
}

/// Set session instructions
async fn session_instructions_set(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let instructions = payload
        .get("instructions")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let success = state
        .session_manager
        .set_instructions(&session_id, instructions.clone());
    Json(serde_json::json!({
        "success": success,
        "sessionId": session_id,
        "instructions": instructions,
    }))
}

// ============================================================
// Session Profile API Endpoints
// ============================================================

use crate::agent::session_profiles::SessionColor;

/// Get session profile
async fn session_profile_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let profile = state.session_profiles.get(&session_id);
    match profile {
        Some(p) => {
            let p = p.read();
            Json(serde_json::json!({
                "sessionId": p.session_id,
                "description": p.description,
                "color": p.color.to_string(),
                "tags": p.tags,
                "createdNotes": p.created_notes,
                "createdAt": p.created_at.to_rfc3339(),
                "updatedAt": p.updated_at.to_rfc3339(),
            }))
        }
        None => {
            // Return default profile for session without one
            Json(serde_json::json!({
                "sessionId": session_id,
                "description": "",
                "color": "blue",
                "tags": [],
                "createdNotes": "",
                "createdAt": null,
                "updatedAt": null,
            }))
        }
    }
}

/// Update session profile
async fn session_profile_update(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let profile = state.session_profiles.get_or_create(&session_id);
    let success;
    {
        let mut p = profile.write();
        if let Some(desc) = payload.get("description").and_then(|v| v.as_str()) {
            p.set_description(desc.to_string());
        }
        if let Some(color_str) = payload.get("color").and_then(|v| v.as_str()) {
            if let Ok(color) = serde_json::from_str::<SessionColor>(&format!("\"{}\"", color_str)) {
                p.set_color(color);
            }
        }
        if let Some(tags) = payload.get("tags").and_then(|v| v.as_array()) {
            for tag in tags {
                if let Some(t) = tag.as_str() {
                    p.add_tag(t.to_string());
                }
            }
        }
        if let Some(notes) = payload.get("createdNotes").and_then(|v| v.as_str()) {
            p.set_created_notes(notes.to_string());
        }
        success = true;
        state.session_profiles.update(&p);
    }
    let p = profile.read();
    Json(serde_json::json!({
        "success": success,
        "sessionId": p.session_id,
        "description": p.description,
        "color": p.color.to_string(),
        "tags": p.tags,
        "createdNotes": p.created_notes,
        "createdAt": p.created_at.to_rfc3339(),
        "updatedAt": p.updated_at.to_rfc3339(),
    }))
}

/// List all session profiles
async fn session_profiles_list(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let summaries = state.session_profiles.list_summaries();
    let tags = state.session_profiles.all_tags();
    Json(serde_json::json!({
        "profiles": summaries,
        "allTags": tags,
        "count": summaries.len(),
    }))
}

/// Delete session profile
async fn session_profile_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let deleted = state.session_profiles.delete(&session_id);
    Json(serde_json::json!({
        "success": deleted,
        "sessionId": session_id,
    }))
}

// ============================================================
// Memory API Endpoints
// ============================================================

/// List all memory facts
async fn memory_list(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let facts = state.memory_manager.list_all();
    Json(serde_json::json!({
        "facts": facts,
        "count": facts.len(),
    }))
}

/// Search memory facts
async fn memory_search(
    State(state): State<Arc<HttpState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let query = params.get("q").map(|v| v.as_str()).unwrap_or("");
    let facts = state.memory_manager.search(query);
    let summaries: Vec<_> = facts
        .iter()
        .map(crate::agent::memory::MemoryFactSummary::from)
        .collect();
    Json(serde_json::json!({
        "query": query,
        "facts": summaries,
        "count": summaries.len(),
    }))
}

/// Add a new memory fact
async fn memory_add(
    State(state): State<Arc<HttpState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (HttpStatusCode, Json<serde_json::Value>)> {
    let content = payload
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            (
                HttpStatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "content required"})),
            )
        })?;

    let category_str = payload
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("general");
    let category = crate::agent::memory::FactCategory::from_str(category_str);

    let importance = payload
        .get("importance")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.5) as f32;

    let source_session = payload
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("http_api")
        .to_string();

    let fact = crate::agent::memory::MemoryFact::new(
        content.to_string(),
        category,
        source_session,
        importance,
    );

    state.memory_manager.add_fact(fact.clone());

    Ok(Json(serde_json::json!({
        "success": true,
        "fact": crate::agent::memory::MemoryFactSummary::from(&fact),
    })))
}

/// Delete a memory fact by ID
async fn memory_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(fact_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let deleted = state.memory_manager.delete_fact(&fact_id);
    Json(serde_json::json!({
        "success": deleted,
        "factId": fact_id,
    }))
}

/// Get facts by category
async fn memory_by_category(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(category): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let cat = crate::agent::memory::FactCategory::from_str(&category);
    let facts = state.memory_manager.get_by_category(&cat);
    let summaries: Vec<_> = facts
        .iter()
        .map(crate::agent::memory::MemoryFactSummary::from)
        .collect();
    Json(serde_json::json!({
        "category": category,
        "facts": summaries,
        "count": summaries.len(),
    }))
}

/// Clear all facts in a category
async fn memory_clear_category(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(category): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let cat = crate::agent::memory::FactCategory::from_str(&category);
    state.memory_manager.clear_category(&cat);
    Json(serde_json::json!({
        "success": true,
        "category": category,
        "message": "Category cleared",
    }))
}

/// Get facts relevant to a session
async fn memory_for_session(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let facts = state.memory_manager.get_for_session(&session_id, 20);
    let summaries: Vec<_> = facts
        .iter()
        .map(crate::agent::memory::MemoryFactSummary::from)
        .collect();
    Json(serde_json::json!({
        "sessionId": session_id,
        "facts": summaries,
        "count": summaries.len(),
    }))
}

/// Get memory stats
async fn memory_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    use crate::agent::memory::FactCategory;

    let total = state.memory_manager.count();
    let all = state.memory_manager.list_all();
    let decay_stats = state.memory_manager.get_decay_stats();

    let mut by_category: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut importance_buckets: std::collections::HashMap<String, u32> =
        std::collections::HashMap::new();
    importance_buckets.insert("high".to_string(), 0); // >= 0.7
    importance_buckets.insert("medium".to_string(), 0); // 0.4-0.7
    importance_buckets.insert("low".to_string(), 0); // < 0.4

    for fact in &all {
        *by_category.entry(fact.category.clone()).or_insert(0) += 1;

        if fact.importance >= 0.7 {
            *importance_buckets.get_mut("high").unwrap() += 1;
        } else if fact.importance >= 0.4 {
            *importance_buckets.get_mut("medium").unwrap() += 1;
        } else {
            *importance_buckets.get_mut("low").unwrap() += 1;
        }
    }

    // Per-category importance breakdown
    let mut category_details: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::new();
    for cat_str in by_category.keys() {
        let cat = FactCategory::from_str(cat_str);
        let facts = state.memory_manager.get_by_category(&cat);
        let high = facts.iter().filter(|f| f.importance >= 0.7).count();
        let medium = facts
            .iter()
            .filter(|f| f.importance >= 0.4 && f.importance < 0.7)
            .count();
        let low = facts.iter().filter(|f| f.importance < 0.4).count();
        category_details.insert(
            cat_str.clone(),
            serde_json::json!({
                "high": high,
                "medium": medium,
                "low": low,
                "total": facts.len(),
            }),
        );
    }

    Json(serde_json::json!({
        "totalFacts": total,
        "byCategory": by_category,
        "importanceDistribution": importance_buckets,
        "categoryDetails": category_details,
        "decay": {
            "decayCycles": decay_stats.decay_cycles,
            "factsDecayed": decay_stats.facts_decayed,
            "lastDecayAt": decay_stats.last_decay_at,
        },
    }))
}

// ============================================================
// Turn History API Endpoints
// ============================================================

/// List turns for a session
async fn turns_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let turns = state.turn_history.get_turns(&session_id);
    Json(serde_json::json!({
        "sessionId": session_id,
        "turns": turns,
        "count": turns.len(),
    }))
}

/// Get a specific turn
async fn turns_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, turn_id)): axum::extract::Path<(String, String)>,
) -> Json<serde_json::Value> {
    match state.turn_history.get_turn(&session_id, &turn_id) {
        Some(turn) => Json(serde_json::json!({
            "success": true,
            "turn": turn,
        })),
        None => Json(serde_json::json!({
            "success": false,
            "error": "Turn not found",
        })),
    }
}

/// Get recent turns across all sessions
async fn turns_recent(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let turns = state.turn_history.get_recent_turns(20);
    Json(serde_json::json!({
        "turns": turns,
        "count": turns.len(),
    }))
}

/// Get turn statistics
async fn turns_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.turn_history.get_stats();
    Json(serde_json::json!({
        "stats": stats,
    }))
}

/// Get turn statistics grouped by time period
async fn turns_stats_period(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Json<serde_json::Value> {
    use crate::agent::turn_history::StatsPeriod;

    let period_str = params.get("period").map(|s| s.as_str()).unwrap_or("daily");
    let limit: usize = params
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7);

    let period = match period_str {
        "hourly" | "hour" => StatsPeriod::Hourly,
        "weekly" | "week" => StatsPeriod::Weekly,
        _ => StatsPeriod::Daily,
    };

    // Limit to reasonable range
    let limit = limit.min(168); // Max 168 hours (1 week of hourly)

    let stats = state.turn_history.get_stats_by_period(period, limit);
    Json(serde_json::json!({
        "period": period_str,
        "limit": limit,
        "stats": stats,
    }))
}

/// Export all turn history as JSON for download/backup
async fn turns_export(State(state): State<Arc<HttpState>>) -> impl axum::response::IntoResponse {
    use axum::http::header;

    let all_turns = state.turn_history.get_all_sessions_turns();
    let turn_count: usize = all_turns.values().map(|t| t.len()).sum();

    let body = serde_json::json!({
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "version": "1.0",
        "turn_count": turn_count,
        "sessions": all_turns,
    });

    let json = serde_json::to_string_pretty(&body).unwrap_or_default();

    axum::response::Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(json))
        .unwrap()
}

/// Get accomplishments for a session
async fn session_accomplishments_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    match state.session_accomplishments.get_summary(&session_id) {
        Some(summary) => Json(serde_json::json!({
            "success": true,
            "sessionId": session_id,
            "accomplishments": summary.accomplishments,
            "stats": summary.stats,
        })),
        None => Json(serde_json::json!({
            "success": true,
            "sessionId": session_id,
            "accomplishments": [],
            "stats": {
                "totalCount": 0,
                "byType": {},
                "turnsWithAccomplishments": 0,
                "toolUsage": {},
                "toolSuccess": {},
                "filesModified": [],
                "successRate": 0.0f32,
            },
        })),
    }
}

/// Get accomplishment summary for a session
async fn session_accomplishments_summary(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    match state.session_accomplishments.get_summary(&session_id) {
        Some(summary) => {
            let text_summary = summary.to_text_summary();
            let context_snippet = summary.to_context_snippet();
            Json(serde_json::json!({
                "success": true,
                "sessionId": session_id,
                "totalAccomplishments": summary.accomplishments.len(),
                "stats": summary.stats,
                "textSummary": text_summary,
                "contextSnippet": context_snippet,
                "startedAt": summary.started_at,
                "generatedAt": summary.generated_at,
            }))
        }
        None => Json(serde_json::json!({
            "success": true,
            "sessionId": session_id,
            "totalAccomplishments": 0,
            "textSummary": "No accomplishments recorded for this session yet.",
            "contextSnippet": "No accomplishments recorded yet.",
        })),
    }
}

/// Clear accomplishments for a session
async fn session_accomplishments_clear(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    state.session_accomplishments.clear(&session_id);
    Json(serde_json::json!({
        "success": true,
        "sessionId": session_id,
        "message": "Accomplishments cleared for session",
    }))
}

/// Get all sessions with their accomplishment stats
async fn session_accomplishments_sessions_list(
    State(state): State<Arc<HttpState>>,
) -> Json<serde_json::Value> {
    let sessions_with_stats = state.session_accomplishments.get_sessions_with_stats();
    Json(serde_json::json!({
        "success": true,
        "sessions": sessions_with_stats,
        "totalSessions": sessions_with_stats.len(),
    }))
}

/// Get tool performance statistics
async fn tool_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.turn_history.get_tool_stats();
    Json(serde_json::json!({
        "stats": stats,
    }))
}

// ============================================================
// Tool Pattern Learning API Endpoints
// ============================================================

/// Get full pattern analysis from the tool pattern learner
async fn pattern_analysis(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let learner = state.tool_pattern_learner.read();
    let analysis = learner.get_analysis();
    Json(serde_json::json!({
        "analysis": {
            "toolStats": analysis.tool_stats.values().map(|s| serde_json::json!({
                "name": s.name,
                "usageCount": s.usage_count,
                "successCount": s.success_count,
                "failureCount": s.failure_count,
                "successRate": s.success_rate,
                "avgDurationMs": s.avg_duration_ms,
                "oftenFollowedBy": s.often_followed_by,
                "oftenPrecededBy": s.often_preceded_by,
            })).collect::<Vec<_>>(),
            "learnedPatterns": analysis.learned_patterns.iter().map(|p| serde_json::json!({
                "id": p.id,
                "tools": p.tools,
                "usageCount": p.usage_count,
                "successRate": p.success_rate,
                "avgDurationMs": p.avg_duration_ms,
                "lastSeen": p.last_seen.to_rfc3339(),
                "firstSeen": p.first_seen.to_rfc3339(),
            })).collect::<Vec<_>>(),
            "overallSuccessRate": analysis.overall_success_rate,
            "totalTurns": analysis.total_turns,
            "totalToolExecutions": analysis.total_tool_executions,
            "analyzedAt": analysis.analyzed_at.to_rfc3339(),
        },
    }))
}

/// Trigger pattern learning from turn history
async fn pattern_learn(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    // Get all turns from turn history
    let all_turns = state.turn_history.get_all_sessions_turns();
    let all_turn_records: Vec<_> = all_turns.into_values().flatten().collect();

    // Learn from all turns
    let mut learner = state.tool_pattern_learner.write();
    learner.learn_from_turns(&all_turn_records);

    let analysis = learner.get_analysis();
    Json(serde_json::json!({
        "success": true,
        "message": format!("Learned from {} turns", analysis.total_turns),
        "totalTurns": analysis.total_turns,
        "totalToolExecutions": analysis.total_tool_executions,
        "overallSuccessRate": analysis.overall_success_rate,
        "learnedPatternsCount": analysis.learned_patterns.len(),
        "toolStatsCount": analysis.tool_stats.len(),
    }))
}

/// Get statistics for a specific tool
async fn pattern_tool_stats(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(tool_name): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let learner = state.tool_pattern_learner.read();
    if let Some(stats) = learner.get_tool_stats(&tool_name) {
        Json(serde_json::json!({
            "found": true,
            "stats": {
                "name": stats.name,
                "usageCount": stats.usage_count,
                "successCount": stats.success_count,
                "failureCount": stats.failure_count,
                "successRate": stats.success_rate,
                "avgDurationMs": stats.avg_duration_ms,
                "oftenFollowedBy": stats.often_followed_by,
                "oftenPrecededBy": stats.often_preceded_by,
            },
        }))
    } else {
        Json(serde_json::json!({
            "found": false,
            "toolName": tool_name,
            "message": "No statistics available for this tool",
        }))
    }
}

/// Get suggested next tools based on current tool sequence
async fn pattern_suggestions(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(current_tools): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let tools: Vec<String> = current_tools
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    let learner = state.tool_pattern_learner.read();
    let suggestions = learner.get_successful_next_tools(&tools);

    Json(serde_json::json!({
        "currentTools": tools,
        "suggestedNextTools": suggestions,
    }))
}

/// Get tool usage tips based on learned patterns
async fn pattern_tips(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let learner = state.tool_pattern_learner.read();
    let tips = learner.generate_tips();
    Json(serde_json::json!({
        "tips": tips,
        "tipCount": tips.len(),
    }))
}

/// Get patterns that start with a specific tool
async fn pattern_by_tool(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(tool_name): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let learner = state.tool_pattern_learner.read();
    let patterns = learner.get_patterns_starting_with(&tool_name);
    Json(serde_json::json!({
        "toolName": tool_name,
        "patterns": patterns.iter().map(|p| serde_json::json!({
            "id": p.id,
            "tools": p.tools,
            "usageCount": p.usage_count,
            "successRate": p.success_rate,
            "avgDurationMs": p.avg_duration_ms,
        })).collect::<Vec<_>>(),
        "patternCount": patterns.len(),
    }))
}

// ============================================================
// Self-Evaluation API Endpoints
// ============================================================

/// Get recent self-evaluations
async fn evaluations_recent(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let evaluations = state.self_evaluation_manager.get_recent(20);
    let summaries: Vec<_> = evaluations.iter().map(|e| e.summary()).collect();
    let stats = state.self_evaluation_manager.get_stats();
    Json(serde_json::json!({
        "evaluations": evaluations,
        "summaries": summaries,
        "stats": stats,
    }))
}

/// Get overall self-evaluation statistics
async fn evaluations_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.self_evaluation_manager.get_stats();
    Json(serde_json::json!({
        "stats": stats,
    }))
}

/// Get evaluations for a specific session
async fn evaluations_for_session(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let evaluations = state.self_evaluation_manager.get_by_session(&session_id);
    let summaries: Vec<_> = evaluations.iter().map(|e| e.summary()).collect();
    Json(serde_json::json!({
        "sessionId": session_id,
        "evaluations": evaluations,
        "summaries": summaries,
        "count": evaluations.len(),
    }))
}

/// Get evaluation for a specific turn
async fn evaluation_for_turn(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(turn_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    match state.self_evaluation_manager.get_by_turn(&turn_id) {
        Some(evaluation) => Json(serde_json::json!({
            "success": true,
            "evaluation": evaluation,
        })),
        None => Json(serde_json::json!({
            "success": false,
            "error": "Evaluation not found",
        })),
    }
}

// ============================================================
// Session Quality API Endpoints
// ============================================================

/// Get session quality analysis
async fn session_quality_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    // Check cache first
    if let Some(quality) = state.session_quality_manager.get_cached(&session_id) {
        return Json(serde_json::json!({
            "success": true,
            "quality": quality,
            "cached": true,
        }));
    }

    // Get turn history for this session
    let turns = state.turn_history.get_turn_records(&session_id);

    // Get evaluations for this session
    let evaluations = state.self_evaluation_manager.get_by_session(&session_id);

    // Analyze session quality (will cache the result)
    let quality = state
        .session_quality_manager
        .analyze_session(&session_id, &turns, &evaluations);

    Json(serde_json::json!({
        "success": true,
        "quality": quality,
        "cached": false,
    }))
}

/// Invalidate cached session quality
async fn session_quality_invalidate(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    state.session_quality_manager.invalidate(&session_id);

    Json(serde_json::json!({
        "success": true,
        "message": "Session quality cache cleared",
    }))
}

/// Get session quality summary list for all sessions
async fn session_quality_list(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    // Use cached summaries from the manager
    let summaries = state.session_quality_manager.get_summaries();

    let qualities: Vec<serde_json::Value> = summaries
        .iter()
        .map(|s| {
            serde_json::json!({
                "sessionId": s.session_id,
                "qualityScore": s.quality_score,
                "turnCount": s.turn_count,
                "issueCount": s.issue_count,
                "rating": s.rating,
                "lastActivity": s.last_activity,
            })
        })
        .collect();

    Json(serde_json::json!({
        "success": true,
        "sessions": qualities,
        "count": qualities.len(),
    }))
}

// ============================================================
// Performance Insights API Endpoints
// ============================================================

/// Get performance insights - actionable recommendations for agent improvement
async fn performance_insights(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    use crate::agent::performance_insights::PerformanceInsightsEngine;

    let engine = PerformanceInsightsEngine::new();
    let analysis = engine.analyze(
        &state.turn_history,
        &state.self_evaluation_manager,
        // Note: session_quality_manager not currently used in analysis
    );

    // Convert insights to JSON
    let insights: Vec<serde_json::Value> = analysis
        .insights
        .iter()
        .map(|i| {
            serde_json::json!({
                "id": i.id,
                "category": i.category.display_name(),
                "severity": i.severity.display_name(),
                "title": i.title,
                "description": i.description,
                "suggestions": i.suggestions,
                "data": i.data,
                "createdAt": i.created_at.to_rfc3339(),
            })
        })
        .collect();

    // Convert tool patterns
    let patterns: Vec<serde_json::Value> = analysis
        .tool_patterns
        .iter()
        .map(|p| {
            serde_json::json!({
                "tools": p.tools,
                "occurrences": p.occurrences,
                "successRate": p.success_rate,
                "isReliable": p.is_reliable,
            })
        })
        .collect();

    Json(serde_json::json!({
        "success": true,
        "insights": insights,
        "insightCount": insights.len(),
        "toolEfficiency": {
            "mostEfficientTool": analysis.tool_efficiency.most_efficient_tool,
            "leastEfficientTool": analysis.tool_efficiency.least_efficient_tool,
            "problematicTools": analysis.tool_efficiency.problematic_tools,
            "avgToolsPerTurn": analysis.tool_efficiency.avg_tools_per_turn,
            "mostUsedTool": analysis.tool_efficiency.most_used_tool,
        },
        "qualityTrend": {
            "currentScore": analysis.quality_trend.current_score,
            "previousScore": analysis.quality_trend.previous_score,
            "trendDirection": analysis.quality_trend.trend_direction,
            "trendMagnitude": analysis.quality_trend.trend_magnitude,
        },
        "toolPatterns": patterns,
        "turnsAnalyzed": analysis.turns_analyzed,
        "analyzedAt": analysis.analyzed_at.to_rfc3339(),
    }))
}

// ============================================================
// Conversation Summary API Endpoints
// ============================================================

/// Get conversation summary for a session
async fn conversation_summary_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let summary_manager = state.conversation_summary.read();
    match summary_manager.get(&session_id) {
        Some(summary) => {
            let needs_summary = summary.needs_summary();
            Json(serde_json::json!({
                "success": true,
                "sessionId": session_id,
                "summary": {
                    "sessionKey": summary.session_key,
                    "topics": summary.topics,
                    "decisions": summary.decisions,
                    "preferences": summary.preferences,
                    "openQuestions": summary.open_questions,
                    "currentFocus": summary.current_focus,
                    "overview": summary.overview,
                    "turnCount": summary.turn_count,
                    "needsSummary": needs_summary,
                    "lastUpdated": summary.last_updated,
                    "startedAt": summary.started_at,
                },
                "systemPrompt": if needs_summary { summary.to_system_prompt() } else { String::new() },
            }))
        }
        None => Json(serde_json::json!({
            "success": false,
            "error": "No conversation summary found for this session",
        })),
    }
}

// ============================================================
// Suggestions API Endpoints
// ============================================================

/// List suggestions for a session
async fn suggestions_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let suggestions = state.suggestion_manager.list_summaries(&session_id);
    Json(serde_json::json!({
        "sessionId": session_id,
        "suggestions": suggestions,
        "count": suggestions.len(),
    }))
}

/// Accept a suggestion
async fn suggestions_accept(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, suggestion_id)): axum::extract::Path<(String, String)>,
) -> Json<serde_json::Value> {
    match state.suggestion_manager.accept(&session_id, &suggestion_id) {
        Some(suggestion) => {
            // Emit suggestion accepted event
            state.event_emitter.emit(Event::SuggestionAccepted {
                session_id: session_id.clone(),
                suggestion_id: suggestion_id.clone(),
                suggestion_type: format!("{:?}", suggestion.suggestion_type),
            });
            Json(serde_json::json!({
                "success": true,
                "sessionId": session_id,
                "suggestionId": suggestion_id,
                "suggestion": suggestion,
            }))
        }
        None => Json(serde_json::json!({
            "success": false,
            "error": "Suggestion not found",
            "sessionId": session_id,
            "suggestionId": suggestion_id,
        })),
    }
}

/// Dismiss a suggestion
async fn suggestions_dismiss(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((session_id, suggestion_id)): axum::extract::Path<(String, String)>,
) -> Json<serde_json::Value> {
    let dismissed = state
        .suggestion_manager
        .dismiss(&session_id, &suggestion_id);
    if dismissed {
        state.event_emitter.emit(Event::SuggestionDismissed {
            session_id: session_id.clone(),
            suggestion_id: suggestion_id.clone(),
        });
    }
    Json(serde_json::json!({
        "success": dismissed,
        "sessionId": session_id,
        "suggestionId": suggestion_id,
    }))
}

// ============================================================================
// Summarizer Configuration and History API
// ============================================================================

/// Get current summarizer configuration
async fn summarizer_config_get(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let config = state.agent.get_summarizer_config();
    Json(serde_json::json!({
        "config": {
            "minMessages": config.min_messages,
            "tokenThreshold": config.token_threshold,
            "enabled": config.enabled,
        }
    }))
}

/// Update summarizer configuration
async fn summarizer_config_update(
    State(state): State<Arc<HttpState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let min_messages = payload
        .get("minMessages")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let token_threshold = payload
        .get("tokenThreshold")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let enabled = payload.get("enabled").and_then(|v| v.as_bool());

    let updated = state
        .agent
        .update_summarizer_config(min_messages, token_threshold, enabled);
    Json(serde_json::json!({
        "config": {
            "minMessages": updated.min_messages,
            "tokenThreshold": updated.token_threshold,
            "enabled": updated.enabled,
        }
    }))
}

/// Get summary history statistics
async fn summarizer_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.agent.get_summary_stats();
    Json(serde_json::json!({
        "stats": {
            "totalSummaries": stats.total_summaries,
            "totalMessagesSummarized": stats.total_messages_summarized,
            "avgCompressionRatio": stats.avg_compression_ratio,
            "sessionsCount": stats.sessions_count,
        }
    }))
}

/// Get recent summary history
async fn summarizer_history_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let limit: usize = params
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);

    let history = state.agent.get_summary_history(limit);
    let entries: Vec<_> = history
        .into_iter()
        .map(|e| {
            serde_json::json!({
                "sessionId": e.session_id,
                "messagesSummarized": e.messages_summarized,
                "originalTokens": e.original_tokens,
                "summaryTokens": e.summary_tokens,
                "compressionRatio": e.compression_ratio,
                "topics": e.topics,
                "createdAt": e.created_at.to_rfc3339(),
            })
        })
        .collect();

    Json(serde_json::json!({
        "entries": entries,
        "count": entries.len(),
    }))
}

/// Get summary history for a specific session
async fn summarizer_history_session(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let history = state.agent.get_session_summary_history(&session_id);
    let entries: Vec<_> = history
        .into_iter()
        .map(|e| {
            serde_json::json!({
                "sessionId": e.session_id,
                "messagesSummarized": e.messages_summarized,
                "originalTokens": e.original_tokens,
                "summaryTokens": e.summary_tokens,
                "compressionRatio": e.compression_ratio,
                "topics": e.topics,
                "createdAt": e.created_at.to_rfc3339(),
            })
        })
        .collect();

    Json(serde_json::json!({
        "sessionId": session_id,
        "entries": entries,
        "count": entries.len(),
    }))
}

/// Get context health report
async fn context_health_get(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let report = state.context_health_monitor.generate_report();
    Json(serde_json::json!({
        "health": {
            "level": format!("{:?}", report.health_level),
            "levelDisplay": report.health_level.display_name(),
            "levelEmoji": report.health_level.emoji(),
            "score": report.health_score,
        },
        "composition": {
            "systemPromptTokens": report.composition.system_prompt_tokens,
            "skillsTokens": report.composition.skills_tokens,
            "historyTokens": report.composition.history_tokens,
            "memoryTokens": report.composition.memory_tokens,
            "notesTokens": report.composition.notes_tokens,
            "totalTokens": report.composition.total_tokens,
            "maxTokens": report.composition.max_tokens,
            "utilizationPct": report.composition.utilization_pct,
        },
        "stats": {
            "totalTurns": report.stats.total_turns,
            "truncationCount": report.stats.truncation_count,
            "summarizationCount": report.stats.summarization_count,
            "refreshCount": report.stats.refresh_count,
            "avgCompressionRatio": report.stats.avg_compression_ratio,
            "totalTokensSaved": report.stats.total_tokens_saved,
            "nearCapacityCount": report.stats.near_capacity_count,
            "peakUtilizationPct": report.stats.peak_utilization_pct,
            "currentSession": report.stats.current_session,
        },
        "recommendations": report.recommendations,
        "recentEvents": report.recent_events.iter().map(|e| serde_json::json!({
            "timestamp": e.timestamp.to_rfc3339(),
            "type": format!("{:?}", e.event_type),
            "messagesAffected": e.messages_affected,
            "tokensBefore": e.tokens_before,
            "tokensAfter": e.tokens_after,
            "compressionRatio": e.compression_ratio,
        })).collect::<Vec<_>>(),
        "timestamp": report.timestamp.to_rfc3339(),
    }))
}

/// Reset context health statistics
async fn context_health_reset(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    state.context_health_monitor.reset();
    Json(serde_json::json!({
        "success": true,
        "message": "Context health statistics reset",
    }))
}

/// Get context advisor stats for a session
async fn context_advisor_get(
    State(_state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    // Access the global context advisors registry
    let advisors = crate::gateway::messages::CONTEXT_ADVISORS.read();
    if let Some(advisor) = advisors.get(&session_id) {
        let stats = advisor.get_stats();
        let advice = advisor.generate_advice();
        Json(serde_json::json!({
            "sessionId": session_id,
            "stats": {
                "turnCount": stats.turn_count,
                "totalTokensProcessed": stats.total_tokens_processed,
                "compressionCount": stats.compression_count,
                "currentUtilization": stats.current_utilization,
                "activePatterns": stats.active_patterns,
                "adviceCount": stats.advice_count,
                "patterns": stats.patterns,
            },
            "advice": advice.iter().map(|a| serde_json::json!({
                "id": a.id,
                "category": a.category,
                "title": a.title,
                "explanation": a.explanation,
                "suggestion": a.suggestion,
                "severity": a.severity,
                "isUrgent": a.is_urgent,
                "timestamp": a.timestamp.to_rfc3339(),
                "triggerPattern": a.trigger_pattern,
            })).collect::<Vec<_>>(),
            "shouldSuggestNewSession": advisor.should_suggest_new_session(),
        }))
    } else {
        Json(serde_json::json!({
            "sessionId": session_id,
            "stats": null,
            "advice": [],
            "shouldSuggestNewSession": false,
        }))
    }
}

/// Reset context advisor for a session
async fn context_advisor_reset(
    State(_state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let mut advisors = crate::gateway::messages::CONTEXT_ADVISORS.write();
    if let Some(advisor) = advisors.get_mut(&session_id) {
        advisor.reset_session_data();
    }
    Json(serde_json::json!({
        "success": true,
        "message": format!("Context advisor reset for session {}", session_id),
    }))
}

/// Get execution safety statistics
async fn safety_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.agent.get_safety_stats();
    Json(serde_json::json!({
        "stats": stats,
        "enabled": state.agent.has_safety_manager(),
    }))
}

/// Get execution safety state for a specific session
async fn safety_session_state(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    if let Some(state) = state.agent.get_safety_state(&session_id) {
        Json(serde_json::json!({
            "sessionId": session_id,
            "consecutiveToolTurns": state.consecutive_tool_turns,
            "totalToolTurns": state.total_tool_turns,
            "isHalted": state.is_halted,
            "warningIssued": state.warning_issued,
            "lastResetAt": state.last_reset_at.to_rfc3339(),
        }))
    } else {
        Json(serde_json::json!({
            "sessionId": session_id,
            "state": "no_data",
            "message": "No safety state recorded for this session",
        }))
    }
}

/// Get current execution safety configuration
async fn safety_config_get(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let config = state.agent.get_safety_config();
    Json(serde_json::json!({
        "config": config,
        "enabled": state.agent.has_safety_manager(),
    }))
}

/// Update execution safety configuration
async fn safety_config_update(
    State(state): State<Arc<HttpState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let max_consecutive_turns = payload
        .get("maxConsecutiveTurns")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let warning_threshold_pct = payload
        .get("warningThresholdPct")
        .and_then(|v| v.as_u64())
        .map(|v| v as u8);
    let enabled = payload.get("enabled").and_then(|v| v.as_bool());

    // Parse safety action from string
    let safety_action = payload
        .get("safetyAction")
        .and_then(|v| v.as_str())
        .map(|s| match s {
            "warn" => crate::agent::SafetyAction::Warn,
            "summarize" => crate::agent::SafetyAction::Summarize,
            "halt" => crate::agent::SafetyAction::Halt,
            "stop" => crate::agent::SafetyAction::Stop,
            _ => crate::agent::SafetyAction::Warn,
        });

    let result = state.agent.update_safety_config(
        max_consecutive_turns,
        warning_threshold_pct,
        safety_action,
        enabled,
    );
    Json(result)
}

// ============================================================================
// Turn Feedback API Handlers
// ============================================================================

/// Submit feedback for a turn
async fn feedback_submit(
    State(state): State<Arc<HttpState>>,
    Json(request): Json<crate::agent::turn_feedback::SubmitFeedbackRequest>,
) -> (
    HttpStatusCode,
    Json<crate::agent::turn_feedback::SubmitFeedbackResponse>,
) {
    // Parse rating
    let rating = match request.parse_rating() {
        Some(r) => r,
        None => {
            return (
                HttpStatusCode::BAD_REQUEST,
                Json(crate::agent::turn_feedback::SubmitFeedbackResponse {
                    success: false,
                    turn_id: request.turn_id,
                    session_id: request.session_id,
                    rating: request.rating,
                    error: Some(
                        "Invalid rating. Must be 'thumbs_up', 'thumbs_down', or 'neutral'"
                            .to_string(),
                    ),
                }),
            );
        }
    };

    // Record feedback
    let feedback = state.turn_feedback.record_feedback(
        &request.turn_id,
        &request.session_id,
        rating,
        request.comment.clone(),
    );

    info!(
        turn_id = %feedback.turn_id,
        session_id = %feedback.session_id,
        rating = ?feedback.rating,
        "Recorded turn feedback"
    );

    (
        HttpStatusCode::OK,
        Json(crate::agent::turn_feedback::SubmitFeedbackResponse {
            success: true,
            turn_id: feedback.turn_id,
            session_id: feedback.session_id,
            rating: feedback.rating.as_str().to_string(),
            error: None,
        }),
    )
}

/// Get feedback for a specific turn
async fn feedback_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(turn_id): axum::extract::Path<String>,
) -> Json<crate::agent::turn_feedback::GetFeedbackResponse> {
    let feedback = state.turn_feedback.get_turn_feedback(&turn_id);

    Json(crate::agent::turn_feedback::GetFeedbackResponse {
        feedback,
        error: None,
    })
}

/// Get all feedback for a session
async fn feedback_session_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<crate::agent::turn_feedback::SessionFeedbackResponse> {
    let feedback = state.turn_feedback.get_session_feedback(&session_id);
    let count = feedback.len();

    Json(crate::agent::turn_feedback::SessionFeedbackResponse {
        session_id,
        feedback,
        count,
    })
}

/// Get feedback summary for a session
async fn feedback_session_summary(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Json<crate::agent::turn_feedback::SessionFeedbackSummaryResponse> {
    let summary = state
        .turn_feedback
        .get_session_feedback_summary(&session_id);

    Json(crate::agent::turn_feedback::SessionFeedbackSummaryResponse { summary })
}

/// Get global feedback statistics
async fn feedback_global_stats(State(state): State<Arc<HttpState>>) -> Json<serde_json::Value> {
    let stats = state.turn_feedback.get_global_stats();
    let sessions = state.turn_feedback.get_sessions_with_feedback();

    Json(serde_json::json!({
        "stats": {
            "totalFeedback": stats.total_feedback,
            "thumbsUpCount": stats.thumbs_up_count,
            "thumbsDownCount": stats.thumbs_down_count,
            "neutralCount": stats.neutral_count,
            "positiveRate": stats.positive_rate,
        },
        "sessionsWithFeedback": sessions.len(),
    }))
}

/// Get feedback trend analysis
async fn feedback_trend_analysis(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(params): axum::extract::Query<TrendAnalysisParams>,
) -> Json<crate::agent::feedback_trend::FeedbackTrendAnalysis> {
    let session_id = params.session_id.as_deref();
    let analysis =
        crate::agent::FeedbackTrendAnalyzer::analyze_trends(&state.turn_feedback, session_id);
    Json(analysis)
}

/// Query parameters for trend analysis
#[derive(Debug, Deserialize)]
pub struct TrendAnalysisParams {
    /// Optional session ID to filter by
    pub session_id: Option<String>,
}

// ============================================================================
// Proactive Alerts API Handlers
// ============================================================================

use crate::agent::proactive_alerts::{
    AlertCategory, AlertRule, ProactiveAlert, ProactiveAlertStats,
};

/// Get all alerts (with optional filtering)
async fn alerts_list(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(params): axum::extract::Query<AlertsListParams>,
) -> Json<AlertsListResponse> {
    let limit = params.limit.unwrap_or(50);
    let include_acknowledged = params.include_acknowledged.unwrap_or(true);
    let severity_filter = params.severity.as_deref();
    let category_filter = params.category.as_deref();

    let manager = state.proactive_alerts.read();
    let mut alerts = if include_acknowledged {
        manager.get_recent_alerts(limit)
    } else {
        manager.get_active_alerts()
    };
    let total = manager.get_stats().total_alerts;

    // Apply severity filter
    if let Some(sev) = severity_filter {
        alerts.retain(|a| a.severity.as_str() == sev);
    }

    // Apply category filter
    if let Some(cat) = category_filter {
        alerts.retain(|a| a.category.as_str() == cat);
    }
    drop(manager);

    let count = alerts.len();
    Json(AlertsListResponse {
        alerts,
        count,
        total,
    })
}

/// Query parameters for listing alerts
#[derive(Debug, Deserialize)]
pub struct AlertsListParams {
    pub limit: Option<usize>,
    pub include_acknowledged: Option<bool>,
    pub severity: Option<String>,
    pub category: Option<String>,
}

/// Response for alerts list
#[derive(Serialize)]
pub struct AlertsListResponse {
    pub alerts: Vec<ProactiveAlert>,
    pub count: usize,
    pub total: u64,
}

/// Get alert statistics
async fn alerts_stats(State(state): State<Arc<HttpState>>) -> Json<ProactiveAlertStats> {
    Json(state.proactive_alerts.read().get_stats())
}

/// Acknowledge an alert
async fn alerts_acknowledge(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(alert_id): axum::extract::Path<String>,
) -> Json<AlertAcknowledgeResponse> {
    let success = state.proactive_alerts.write().acknowledge_alert(&alert_id);
    Json(AlertAcknowledgeResponse { success, alert_id })
}

/// Response for alert acknowledgement
#[derive(Serialize)]
pub struct AlertAcknowledgeResponse {
    pub success: bool,
    pub alert_id: String,
}

/// Delete a specific alert
async fn alerts_delete(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(alert_id): axum::extract::Path<String>,
) -> Json<AlertDeleteResponse> {
    // Note: The manager doesn't have a direct delete, so we acknowledge it instead
    let success = state.proactive_alerts.write().acknowledge_alert(&alert_id);
    Json(AlertDeleteResponse { success, alert_id })
}

/// Response for alert deletion
#[derive(Serialize)]
pub struct AlertDeleteResponse {
    pub success: bool,
    pub alert_id: String,
}

/// Clear all alerts
async fn alerts_clear(State(state): State<Arc<HttpState>>) -> Json<AlertClearResponse> {
    state.proactive_alerts.write().clear_alerts();
    Json(AlertClearResponse { success: true })
}

/// Response for clearing alerts
#[derive(Serialize)]
pub struct AlertClearResponse {
    pub success: bool,
}

/// Get alert rules
async fn alerts_rules_get(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(params): axum::extract::Query<AlertRulesParams>,
) -> Json<AlertRulesResponse> {
    let category = params
        .category
        .as_ref()
        .and_then(|c| match c.to_lowercase().as_str() {
            "context_health" => Some(AlertCategory::ContextHealth),
            "feedback_trend" => Some(AlertCategory::FeedbackTrend),
            "safety" => Some(AlertCategory::Safety),
            "scheduled_task" => Some(AlertCategory::ScheduledTask),
            "memory" => Some(AlertCategory::Memory),
            "quality" => Some(AlertCategory::Quality),
            "self_evaluation" => Some(AlertCategory::SelfEvaluation),
            "general" => Some(AlertCategory::General),
            _ => None,
        });

    let rules = state.proactive_alerts.read().get_rules(category);
    Json(AlertRulesResponse { rules })
}

/// Query parameters for alert rules
#[derive(Debug, Deserialize)]
pub struct AlertRulesParams {
    pub category: Option<String>,
}

/// Response for alert rules
#[derive(Serialize)]
pub struct AlertRulesResponse {
    pub rules: Vec<AlertRule>,
}

/// Update an alert rule
async fn alerts_rules_update(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path((category, rule_name)): axum::extract::Path<(String, String)>,
    axum::extract::Query(params): axum::extract::Query<AlertRuleUpdateParams>,
) -> Json<AlertRuleUpdateResponse> {
    let cat = match category.to_lowercase().as_str() {
        "context_health" => AlertCategory::ContextHealth,
        "feedback_trend" => AlertCategory::FeedbackTrend,
        "safety" => AlertCategory::Safety,
        "scheduled_task" => AlertCategory::ScheduledTask,
        "memory" => AlertCategory::Memory,
        "quality" => AlertCategory::Quality,
        "self_evaluation" => AlertCategory::SelfEvaluation,
        "general" => AlertCategory::General,
        _ => {
            return Json(AlertRuleUpdateResponse {
                success: false,
                error: Some("Invalid category".to_string()),
            });
        }
    };

    let success = state.proactive_alerts.write().update_rule(
        cat,
        &rule_name,
        params.enabled,
        params.cooldown_secs,
    );

    Json(AlertRuleUpdateResponse {
        success,
        error: if success {
            None
        } else {
            Some("Rule not found".to_string())
        },
    })
}

/// Query parameters for updating alert rule
#[derive(Debug, Deserialize)]
pub struct AlertRuleUpdateParams {
    pub enabled: Option<bool>,
    pub cooldown_secs: Option<u64>,
}

/// Response for alert rule update
#[derive(Serialize)]
pub struct AlertRuleUpdateResponse {
    pub success: bool,
    pub error: Option<String>,
}
