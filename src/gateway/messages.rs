//! Message handlers

use crate::agent::context_manager::ContextManager;
use crate::agent::session_notes::SessionNotesManager;
use crate::agent::suggestion::SuggestionEngine;
use crate::agent::tools::ToolExecutor;
use crate::agent::ConversationSummaryManager;
use crate::agent::MemoryManager;
use crate::agent::SuggestionManager;
use crate::agent::TurnHistoryManager;
use crate::agent::{Agent, Scheduler, SessionSkillManager, TaskManager, TurnFeedbackManager};
use crate::common::{Error, Result};
use crate::config::Config;
use crate::gateway::events::{Event, EventEmitter};
use crate::gateway::protocol::{error_codes::*, *};
use crate::gateway::session::SessionManager;
use crate::persistence::HistoryManager;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::{debug, error, info};

lazy_static::lazy_static! {
    static ref TOOL_EXECUTOR: ToolExecutor = ToolExecutor::new();
    /// Per-session context advisors
    pub static ref CONTEXT_ADVISORS: parking_lot::RwLock<std::collections::HashMap<String, crate::agent::ContextAdvisor>> = parking_lot::RwLock::new(std::collections::HashMap::new());
    /// Tool strategy engine for providing tool usage guidance
    static ref TOOL_STRATEGY: crate::agent::ToolStrategy = crate::agent::ToolStrategy::new();
}

/// A server-generated unique request ID for tracing
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestId(String);

impl RequestId {
    /// Generate a new unique request ID
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    #[allow(dead_code)]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "req:{}", &self.0[..8])
    }
}

/// Message handler context
#[derive(Clone)]
#[allow(clippy::too_many_arguments)]
pub struct HandlerContext {
    pub session_manager: Arc<SessionManager>,
    pub history_manager: Arc<HistoryManager>,
    pub event_emitter: Arc<EventEmitter>,
    pub config: Arc<RwLock<Config>>,
    pub agent: Arc<Agent>,
    pub shutdown_tx: broadcast::Sender<()>,
    pub skill_manager: Arc<SessionSkillManager>,
    pub task_manager: Arc<TaskManager>,
    pub scheduler: Arc<Scheduler>,
    /// Per-session suggestion engines for proactive suggestions (Arc for Clone)
    pub suggestion_engines: Arc<RwLock<HashMap<String, SuggestionEngine>>>,
    /// User preferences manager
    pub preferences: Arc<crate::preferences::PreferencesManager>,
    /// Session notes manager
    pub session_notes: Arc<SessionNotesManager>,
    /// Suggestion manager for tracking active suggestions and feedback
    pub suggestion_manager: Arc<SuggestionManager>,
    /// Long-term memory manager for storing extracted facts
    pub memory_manager: Arc<MemoryManager>,
    /// Turn history manager for tracking agent turns
    pub turn_history: Arc<TurnHistoryManager>,
    /// Conversation summary manager for tracking conversation state
    pub conversation_summary: Arc<RwLock<ConversationSummaryManager>>,
    /// Self-evaluation manager for agent performance evaluation
    pub self_evaluation_manager: Arc<crate::agent::SelfEvaluationManager>,
    /// Session quality manager for tracking session quality metrics
    pub session_quality_manager: Arc<crate::agent::SessionQualityManager>,
    /// Context health monitor for tracking context utilization
    pub context_health_monitor: Arc<crate::agent::ContextHealthMonitor>,
    /// Tool pattern learner for learning from turn history
    pub tool_pattern_learner: Arc<RwLock<crate::agent::ToolPatternLearner>>,
    /// Session accomplishments tracker
    pub session_accomplishments: Arc<crate::agent::SessionAccomplishmentsManager>,
    /// Session profile manager for managing session metadata (description, color, tags)
    pub session_profiles: Arc<crate::agent::SessionProfileManager>,
    /// Turn feedback manager for tracking user feedback on agent responses
    pub turn_feedback_manager: Arc<TurnFeedbackManager>,
    /// Skill tracker for tracking skill activations and effectiveness
    pub skill_tracker: Arc<crate::agent::SkillTracker>,
    /// Skill synergy analyzer for analyzing skill pair effectiveness
    pub skill_synergy: Arc<crate::agent::SkillSynergyAnalyzer>,
    /// Tool sequence advisor for context-aware tool recommendations
    pub tool_sequence_advisor: Arc<crate::agent::ToolSequenceAdvisor>,
}

impl HandlerContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_manager: Arc<SessionManager>,
        history_manager: Arc<HistoryManager>,
        event_emitter: Arc<EventEmitter>,
        config: Arc<RwLock<Config>>,
        agent: Arc<Agent>,
        shutdown_tx: broadcast::Sender<()>,
        skill_manager: Arc<SessionSkillManager>,
        task_manager: Arc<TaskManager>,
        scheduler: Arc<Scheduler>,
        suggestion_engines: Arc<RwLock<HashMap<String, SuggestionEngine>>>,
        preferences: Arc<crate::preferences::PreferencesManager>,
        session_notes: Arc<SessionNotesManager>,
        suggestion_manager: Arc<SuggestionManager>,
        memory_manager: Arc<MemoryManager>,
        turn_history: Arc<TurnHistoryManager>,
        conversation_summary: Arc<RwLock<ConversationSummaryManager>>,
        self_evaluation_manager: Arc<crate::agent::SelfEvaluationManager>,
        session_quality_manager: Arc<crate::agent::SessionQualityManager>,
        context_health_monitor: Arc<crate::agent::ContextHealthMonitor>,
        tool_pattern_learner: Arc<RwLock<crate::agent::ToolPatternLearner>>,
        session_accomplishments: Arc<crate::agent::SessionAccomplishmentsManager>,
        session_profiles: Arc<crate::agent::SessionProfileManager>,
        turn_feedback_manager: Arc<TurnFeedbackManager>,
        skill_tracker: Arc<crate::agent::SkillTracker>,
        skill_synergy: Arc<crate::agent::SkillSynergyAnalyzer>,
    ) -> Self {
        // Create the tool sequence advisor using existing components
        let tool_sequence_advisor = Arc::new(crate::agent::ToolSequenceAdvisor::new(
            tool_pattern_learner.clone(),
            skill_synergy.clone(),
        ));

        Self {
            session_manager,
            history_manager,
            event_emitter,
            config,
            agent,
            shutdown_tx,
            skill_manager,
            task_manager,
            scheduler,
            suggestion_engines,
            preferences,
            session_notes,
            suggestion_manager,
            memory_manager,
            turn_history,
            conversation_summary,
            self_evaluation_manager,
            session_quality_manager,
            context_health_monitor,
            tool_pattern_learner,
            session_accomplishments,
            session_profiles,
            turn_feedback_manager,
            skill_tracker,
            skill_synergy,
            tool_sequence_advisor,
        }
    }

    /// Get or create a suggestion engine for a session
    pub fn get_suggestion_engine(&self, session_key: &str) -> Arc<RwLock<SuggestionEngine>> {
        let mut engines = self.suggestion_engines.write();
        let engine = engines.entry(session_key.to_string()).or_default();
        // Clone the engine state and wrap in a new RwLock for the returned Arc
        let cloned_engine = engine.clone();
        Arc::new(RwLock::new(cloned_engine))
    }

    /// Emit a proactive alert event
    pub fn emit_proactive_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        message: &str,
        session_id: Option<String>,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        self.event_emitter.emit(Event::ProactiveAlert {
            id: uuid::Uuid::new_v4().to_string(),
            category: category.to_string(),
            severity: severity.to_string(),
            title: title.to_string(),
            message: message.to_string(),
            session_id,
            created_at,
        });
    }
}

/// Handle an incoming request
pub async fn handle_request(ctx: &HandlerContext, request: Request) -> Option<Response> {
    let request_id = RequestId::new();
    let jsonrpc_id = request.id().map(String::from);
    let method = request.method().to_string();
    let params = request.params().clone();

    info!(
        request_id = %request_id,
        method = %method,
        jsonrpc_id = %jsonrpc_id.as_deref().unwrap_or("none"),
        "Incoming JSON-RPC request"
    );

    let result = match method.as_str() {
        methods::PING => handle_ping(jsonrpc_id.clone()).await,
        methods::SESSIONS_LIST => handle_sessions_list(ctx, jsonrpc_id.clone(), params).await,
        methods::SESSIONS_SEND => {
            handle_sessions_send(ctx, request_id.clone(), jsonrpc_id.clone(), params).await
        }
        methods::SESSIONS_HISTORY => handle_sessions_history(ctx, jsonrpc_id.clone(), params).await,
        methods::SESSIONS_DELETE => handle_sessions_delete(ctx, jsonrpc_id.clone(), params).await,
        methods::SESSION_RENAME => handle_session_rename(ctx, jsonrpc_id.clone(), params).await,
        methods::SESSION_CANCEL => handle_session_cancel(ctx, jsonrpc_id.clone(), params).await,
        methods::SESSION_CONFIRM_ACTION => {
            handle_session_confirm_action(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_INSTRUCTIONS_GET => {
            handle_session_instructions_get(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_INSTRUCTIONS_SET => {
            handle_session_instructions_set(ctx, jsonrpc_id.clone(), params).await
        }
        methods::AGENT_TURN => {
            handle_agent_turn(ctx, request_id.clone(), jsonrpc_id.clone(), params).await
        }
        methods::AGENT_SPAWN => handle_agent_spawn(ctx, jsonrpc_id.clone(), params).await,
        methods::EXEC => handle_exec(request_id.clone(), jsonrpc_id.clone(), params).await,
        methods::TOOLS_LIST => handle_tools_list(jsonrpc_id.clone()).await,
        methods::TOOL_EXECUTE => {
            handle_tool_execute(request_id.clone(), jsonrpc_id.clone(), params).await
        }
        methods::STATUS => handle_status(ctx, jsonrpc_id.clone()).await,
        methods::SHUTDOWN => handle_shutdown(ctx, jsonrpc_id.clone()).await,
        methods::AGENT_CIRCUIT_BREAKER => {
            handle_agent_circuit_breaker(ctx, jsonrpc_id.clone()).await
        }
        methods::TASK_CREATE => handle_task_create(ctx, jsonrpc_id.clone(), params).await,
        methods::TASK_LIST => handle_task_list(ctx, jsonrpc_id.clone(), params).await,
        methods::TASK_GET => handle_task_get(ctx, jsonrpc_id.clone(), params).await,
        methods::TASK_START => handle_task_start(ctx, jsonrpc_id.clone(), params).await,
        methods::TASK_CANCEL => handle_task_cancel(ctx, jsonrpc_id.clone(), params).await,
        methods::TASK_REMOVE => handle_task_remove(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_CREATE => handle_scheduled_create(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_LIST => handle_scheduled_list(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_GET => handle_scheduled_get(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_PAUSE => handle_scheduled_pause(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_RESUME => handle_scheduled_resume(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_DELETE => handle_scheduled_delete(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_ENABLE => handle_scheduled_enable(ctx, jsonrpc_id.clone(), params).await,
        methods::SCHEDULED_DISABLE => {
            handle_scheduled_disable(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SCHEDULED_FIRE_NOW => {
            handle_scheduled_fire_now(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_NOTES_LIST => {
            handle_session_notes_list(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_NOTES_ADD => {
            handle_session_notes_add(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_NOTES_UPDATE => {
            handle_session_notes_update(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_NOTES_DELETE => {
            handle_session_notes_delete(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_SUGGESTIONS_LIST => {
            handle_session_suggestions_list(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_SUGGESTIONS_ACCEPT => {
            handle_session_suggestions_accept(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SESSION_SUGGESTIONS_DISMISS => {
            handle_session_suggestions_dismiss(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SUMMARIZER_CONFIG_GET => {
            handle_summarizer_config_get(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SUMMARIZER_CONFIG_SET => {
            handle_summarizer_config_set(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SUMMARIZER_HISTORY_LIST => {
            handle_summarizer_history_list(ctx, jsonrpc_id.clone(), params).await
        }
        methods::SUMMARIZER_STATS => handle_summarizer_stats(ctx, jsonrpc_id.clone(), params).await,

        _ => Err(Error::Protocol(format!("Unknown method: {}", method))),
    };

    match result {
        Ok(value) => {
            info!(request_id = %request_id, method = %method, "JSON-RPC request succeeded");
            Some(ResponseSuccess::new(jsonrpc_id, value).into())
        }
        Err(e) => {
            error!(request_id = %request_id, method = %method, error = %e, "JSON-RPC request failed");
            let err_response = map_error_to_response(jsonrpc_id, &e);
            Some(err_response.into())
        }
    }
}

/// Map internal Error to JSON-RPC ResponseError with proper codes and recovery suggestions
fn map_error_to_response(id: Option<String>, error: &Error) -> ResponseError {
    match error {
        Error::SessionNotFound(session_id) => {
            ResponseError::with_recovery(
                id,
                SESSION_NOT_FOUND,
                format!("Session not found: {}", session_id),
                "Check the session ID or create a new session using sessions.create",
            )
        }
        Error::Agent(msg) => {
            // Check for common agent errors and provide specific recovery
            let (code, recovery) = if msg.contains("API key") || msg.contains("api key") {
                (
                    AUTH_ERROR,
                    "Check your API key configuration. Set the ANTHROPIC_API_KEY or OPENAI_API_KEY environment variable.",
                )
            } else if msg.contains("rate limit") {
                (
                    RATE_LIMIT_ERROR,
                    "Rate limit exceeded. Wait a moment before retrying or increase the rate limit in config.",
                )
            } else if msg.contains("timeout") || msg.contains("Timeout") {
                (
                    TIMEOUT_ERROR,
                    "Request timed out. Try again with a shorter request or check network connectivity.",
                )
            } else if msg.contains("model") {
                (
                    AGENT_ERROR,
                    "Model configuration issue. Check the model name in your config and ensure it's available.",
                )
            } else {
                (
                    AGENT_ERROR,
                    "An error occurred with the AI agent. Check logs for details and try again.",
                )
            };
            ResponseError::with_recovery(id, code, msg.clone(), recovery)
        }
        Error::Tool(msg) => {
            ResponseError::with_recovery(
                id,
                TOOL_ERROR,
                format!("Tool execution failed: {}", msg),
                "Check the tool name and parameters. Use tools.list to see available tools.",
            )
        }
        Error::Config(msg) => {
            ResponseError::with_recovery(
                id,
                CONFIG_ERROR,
                format!("Configuration error: {}", msg),
                "Check your config.json file and ensure all required fields are present and valid.",
            )
        }
        Error::Network(msg) => {
            let recovery = if msg.contains("connection") || msg.contains("connect") {
                "Check your network connection and ensure the API endpoint is reachable."
            } else if msg.contains("dns") {
                "DNS resolution failed. Check your network settings and API base URL."
            } else {
                "A network error occurred. Check your connection and try again."
            };
            ResponseError::with_recovery(id, NETWORK_ERROR, msg.clone(), recovery)
        }
        Error::Protocol(msg) => {
            ResponseError::with_recovery(
                id,
                PROTOCOL_ERROR,
                format!("Protocol error: {}", msg),
                "Ensure the request follows the JSON-RPC 2.0 specification with correct parameter types.",
            )
        }
        Error::Auth(msg) => {
            ResponseError::with_recovery(
                id,
                AUTH_ERROR,
                format!("Authentication error: {}", msg),
                "Check your API keys are correctly configured in the environment or config file.",
            )
        }
        Error::Timeout => {
            ResponseError::with_recovery(
                id,
                TIMEOUT_ERROR,
                "Request timed out",
                "The request took too long to complete. Try again or increase the timeout setting.",
            )
        }
        Error::Cancelled => {
            ResponseError::with_recovery(
                id,
                INTERNAL_ERROR,
                "Request was cancelled",
                "The request was cancelled. This may be due to a shutdown. Try again if needed.",
            )
        }
        Error::ActionDenied => {
            ResponseError::with_recovery(
                id,
                USER_DENIED_ERROR,
                "Action was denied by user",
                "The action plan was not confirmed by the user. To execute tools, confirm when prompted.",
            )
        }
        Error::Io(msg) => {
            ResponseError::with_recovery(
                id,
                INTERNAL_ERROR,
                format!("IO error: {}", msg),
                "A file system error occurred. Check disk space and file permissions.",
            )
        }
        Error::Json(msg) => {
            ResponseError::with_recovery(
                id,
                INVALID_REQUEST,
                format!("JSON parsing error: {}", msg),
                "The request body contains invalid JSON. Check the request format.",
            )
        }
        Error::WebSocket(msg) => {
            ResponseError::with_recovery(
                id,
                WS_ERROR,
                format!("WebSocket error: {}", msg),
                "A WebSocket error occurred. Check network connectivity and try reconnecting.",
            )
        }
        Error::Plugin(msg) => {
            ResponseError::with_recovery(
                id,
                INTERNAL_ERROR,
                format!("Plugin error: {}", msg),
                "A plugin error occurred. Check plugin configuration and logs.",
            )
        }
        Error::Other(msg) => {
            // Check for common patterns to give better recovery
            let recovery = if msg.contains("not configured") {
                "Required configuration is missing. Check config.json or environment variables."
            } else {
                "An unexpected error occurred. Check logs for details."
            };
            ResponseError::with_recovery(id, INTERNAL_ERROR, msg.clone(), recovery)
        }
    }
}

/// Generate system prompt supplement from active skills and session notes for a session
fn generate_context_prompt(
    ctx: &HandlerContext,
    session_key: &str,
    current_message: &str,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    // 0. User preferences (global settings - included for context)
    // This includes agent persona, timezone, language preferences
    let preferences_prompt = ctx.preferences.get_system_prompt_addition();
    if !preferences_prompt.is_empty() {
        parts.push(preferences_prompt);
    }

    // 1. Active skills
    let active_skills = ctx.skill_manager.get_active_skills(session_key);
    if !active_skills.is_empty() {
        let mut skills_part = String::from("## Active Skills\n\n");
        skills_part.push_str("The following skills are available for this conversation:\n\n");
        for skill_name in &active_skills {
            if let Some(skill) = ctx.skill_manager.get_skill(skill_name) {
                skills_part.push_str(&format!("### {}\n", skill.name));
                skills_part.push_str(&format!("{}\n\n", skill.description));
                skills_part.push_str(&format!("Instructions: {}\n", skill.instructions));
                if !skill.tool_names.is_empty() {
                    skills_part.push_str(&format!("Tools: {}\n\n", skill.tool_names.join(", ")));
                }
                // Include task templates if available
                if skill.has_templates() {
                    skills_part.push_str("Available Task Templates:\n");
                    for template in &skill.templates {
                        skills_part.push_str(&format!(
                            "- **{}**: {}\n",
                            template.name, template.description
                        ));
                        if !template.required_tools.is_empty() {
                            skills_part.push_str(&format!(
                                "  Tools needed: {}\n",
                                template.required_tools.join(", ")
                            ));
                        }
                        if !template.example.is_empty() {
                            skills_part.push_str(&format!("  Example: {}\n", template.example));
                        }
                    }
                    skills_part.push('\n');
                }
            }
        }
        parts.push(skills_part);
    }

    // 1b. Tool Strategy - provide tool usage guidance based on user intent
    let strategy_prompt = TOOL_STRATEGY.generate_strategy_prompt(current_message);
    if !strategy_prompt.is_empty() {
        parts.push(strategy_prompt);
    }

    // 1c. Learned Tool Performance - historical patterns from past tool executions
    // Integrate tool pattern learner data to help agent make informed tool decisions
    if let Some(learner) = ctx.tool_pattern_learner.try_read() {
        let tips = learner.generate_tips();
        if !tips.is_empty() {
            let mut tips_part = String::from("## Historical Tool Performance\n\n");
            tips_part.push_str("Based on your past tool executions:\n\n");
            for tip in &tips {
                tips_part.push_str(&format!("- {}\n", tip));
            }
            parts.push(tips_part);
        }
    }

    // 1d. Skill Synergy Insights - based on historical skill pair effectiveness
    // Analyze which skill combinations lead to better outcomes
    {
        let active_skills = ctx.skill_manager.get_active_skills(session_key);
        if active_skills.len() >= 2 {
            // Find synergistic pairs among currently active skills
            let mut synergy_insights: Vec<String> = Vec::new();
            for i in 0..active_skills.len() {
                for j in (i + 1)..active_skills.len() {
                    if let Some(score) = ctx
                        .skill_synergy
                        .get_pair_synergy(&active_skills[i], &active_skills[j])
                    {
                        if score.confidence >= 0.3 && score.score > 0.2 {
                            synergy_insights.push(format!(
                                "- {} + {}: {} (confidence: {:.0}%)",
                                active_skills[i],
                                active_skills[j],
                                score.pattern.description(),
                                score.confidence * 100.0
                            ));
                        }
                    }
                }
            }
            if !synergy_insights.is_empty() {
                let mut synergy_part = String::from("## Skill Combination Insights\n\n");
                synergy_part.push_str("Based on your historical patterns:\n\n");
                for insight in &synergy_insights {
                    synergy_part.push_str(&format!("{}\n", insight));
                }
                parts.push(synergy_part);
            }
        }
    }

    // 1e. Tool Sequence Advisor - context-aware tool sequencing recommendations
    // Analyze what the user is trying to do and recommend specific tool sequences
    let tool_sequence_prompt = ctx
        .tool_sequence_advisor
        .generate_prompt_section(current_message);
    if !tool_sequence_prompt.is_empty() {
        parts.push(tool_sequence_prompt);
    }

    // 2. Session notes
    if let Some(notes_part) = ctx.session_notes.to_system_prompt_addition(session_key) {
        parts.push(notes_part);
    }

    // 3. Memory - relevant facts from long-term memory
    // Use message-relevant search to find facts related to the current conversation
    // This helps the agent recall relevant information even from past sessions
    let relevance_memory_prompt = ctx
        .memory_manager
        .generate_context_prompt(current_message, 5);
    if !relevance_memory_prompt.is_empty() {
        parts.push(relevance_memory_prompt);
    }

    // 3b. Conversation summary - for longer conversations to maintain context
    {
        let summary_manager = ctx.conversation_summary.read();
        if let Some(summary) = summary_manager.get(session_key) {
            let summary_prompt = summary.to_system_prompt();
            if !summary_prompt.is_empty() {
                parts.push(summary_prompt);
            }
        }
    }

    // 3c. Cross-session accomplishments - relevant accomplishments from other sessions
    // Find accomplishments from past sessions that are relevant to the current task
    // This helps the Agent understand what the user has accomplished in similar situations
    let accomplishments_prompt =
        ctx.session_accomplishments
            .find_relevant_accomplishments(current_message, session_key, 5);
    if !accomplishments_prompt.is_empty() {
        parts.push(accomplishments_prompt);
    }

    // 4. Session instructions (highest priority - user-defined persona/instructions)
    if let Some(instr) = ctx.session_manager.get_instructions(session_key) {
        if !instr.trim().is_empty() {
            parts.push(format!("## Session Instructions\n\n{}\n", instr.trim()));
        }
    }

    // 4b. Self-Awareness - insights from self-evaluation to help agent improve
    let self_awareness = ctx
        .self_evaluation_manager
        .generate_self_awareness_prompt(session_key);
    if !self_awareness.is_empty() {
        parts.push(self_awareness);
    }

    // 4c. User Feedback Guidance - synthesized guidance from user thumbs up/down feedback
    // This provides a closed feedback loop: user ratings directly inform agent behavior
    let feedback_guidance = ctx
        .turn_feedback_manager
        .generate_feedback_guidance(session_key);
    if !feedback_guidance.is_empty() {
        parts.push(feedback_guidance);
    }

    if parts.is_empty() {
        None
    } else {
        let mut prompt = String::from("\n\n");
        prompt.push_str(&parts.join("\n\n"));
        Some(prompt)
    }
}

/// Handle ping
async fn handle_ping(_id: Option<String>) -> Result<serde_json::Value> {
    Ok(serde_json::json!({ "pong": true }))
}

/// Handle sessions.list
async fn handle_sessions_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    _params: serde_json::Value,
) -> Result<serde_json::Value> {
    let sessions = ctx.session_manager.list();
    let session_infos: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            let session = s.read();
            serde_json::json!({
                "id": session.id,
                "label": session.label,
                "instructions": session.instructions,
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
            })
        })
        .collect();

    Ok(serde_json::json!({ "sessions": session_infos }))
}

/// Handle sessions.history
async fn handle_sessions_history(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    if let Some(history) = ctx.history_manager.get(session_key) {
        let history = history.read();
        Ok(serde_json::json!({
            "sessionId": history.session_id,
            "messages": history.messages,
        }))
    } else {
        Ok(serde_json::json!({
            "sessionId": session_key,
            "messages": [],
        }))
    }
}

/// Handle sessions.delete
async fn handle_sessions_delete(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionKey required".to_string()))?
        .to_string();

    // Prevent deleting the main session
    if session_key == "main" {
        return Err(Error::Protocol(
            "Cannot delete the main session".to_string(),
        ));
    }

    // Remove from session manager
    let removed = ctx.session_manager.remove(&session_key);

    if removed.is_none() {
        return Err(Error::SessionNotFound(session_key.to_string()));
    }

    // Remove history for this session
    ctx.history_manager.remove(&session_key);

    info!(session_id = %session_key, "Deleted session");

    Ok(serde_json::json!({
        "deleted": true,
        "sessionId": session_key,
    }))
}

/// Handle session.rename
async fn handle_session_rename(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionKey required".to_string()))?
        .to_string();

    // Label is optional - if null or omitted, clears the label
    let new_label = params
        .get("label")
        .and_then(|v| v.as_str().map(String::from))
        .or_else(|| {
            params
                .get("label")
                .and_then(|v| v.as_str().map(String::from))
        });

    // Update session label
    let success = ctx.session_manager.rename(&session_key, new_label.clone());

    if !success {
        return Err(Error::SessionNotFound(session_key.to_string()));
    }

    info!(session_id = %session_key, ?new_label, "Renamed session");

    Ok(serde_json::json!({
        "success": true,
        "sessionId": session_key,
        "label": new_label,
    }))
}

/// Handle session.cancel - cancel an ongoing agent turn
async fn handle_session_cancel(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    // Try to cancel the turn
    let was_active = ctx.agent.cancel_turn(session_key);

    if was_active {
        // Emit cancellation event
        ctx.event_emitter.emit(Event::TurnCancelled {
            session_id: session_key.to_string(),
        });
        info!(session_id = %session_key, "Cancelled ongoing turn");
    } else {
        debug!(session_id = %session_key, "No active turn to cancel");
    }

    Ok(serde_json::json!({
        "success": true,
        "sessionId": session_key,
        "cancelled": was_active,
    }))
}

/// Handle session.confirm_action - confirm or deny a pending action plan
async fn handle_session_confirm_action(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let plan_id = params
        .get("planId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("planId required".to_string()))?;

    let confirmed = params
        .get("confirmed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Try to confirm/deny the action
    let action_confirmed = ctx.agent.confirm_action(session_key, plan_id, confirmed);

    if action_confirmed {
        info!(session_id = %session_key, plan_id = %plan_id, confirmed = confirmed, "Action plan confirmation processed");
    } else {
        debug!(session_id = %session_key, plan_id = %plan_id, "No pending action plan found or different plan_id");
    }

    Ok(serde_json::json!({
        "success": true,
        "sessionId": session_key,
        "planId": plan_id,
        "confirmed": action_confirmed,
    }))
}

/// Handle session.instructions.get - get session instructions
async fn handle_session_instructions_get(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let instructions = ctx.session_manager.get_instructions(session_key);

    Ok(serde_json::json!({
        "sessionId": session_key,
        "instructions": instructions,
    }))
}

/// Handle session.instructions.set - set session instructions
async fn handle_session_instructions_set(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let instructions = params
        .get("instructions")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let success = ctx
        .session_manager
        .set_instructions(session_key, instructions.clone());

    if success {
        info!(session_id = %session_key, "Session instructions updated");
    } else {
        debug!(session_id = %session_key, "Session not found for instructions update");
    }

    Ok(serde_json::json!({
        "success": success,
        "sessionId": session_key,
        "instructions": instructions,
    }))
}

/// Handle sessions.send
async fn handle_sessions_send(
    ctx: &HandlerContext,
    request_id: RequestId,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionKey required".to_string()))?;

    let message = params
        .get("message")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("message required".to_string()))?;

    debug!(
        "[{}] Session {} received message: {}",
        request_id, session_key, message
    );

    // Add to history
    ctx.history_manager
        .add_message(session_key, crate::types::Message::user(message));

    // Forward to agent
    ctx.agent.send_message(session_key, message, None).await?;

    Ok(serde_json::json!({ "sent": true }))
}

/// Handle agent.turn (send message to agent and get response)
async fn handle_agent_turn(
    ctx: &HandlerContext,
    request_id: RequestId,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let message = params
        .get("message")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("message required".to_string()))?;

    let session_key = params
        .get("sessionKey")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    debug!("[{}] Agent turn: session={}", request_id, session_key);

    // Try to run memory decay (non-blocking, only runs if enough time has passed)
    let _ = ctx.memory_manager.try_decay();

    // Track turn start time and message for history recording
    let turn_start_time = std::time::Instant::now();
    let turn_user_message = message.to_string();

    // Emit turn started event
    ctx.event_emitter.emit(Event::TurnStarted {
        session_id: session_key.to_string(),
        message: message.to_string(),
    });

    // Add user message to history
    ctx.history_manager
        .add_message(session_key, crate::types::Message::user(message));

    // Generate context prompt (skills + session notes) for this session
    let skill_prompt = generate_context_prompt(ctx, session_key, message);

    // Emit thinking event
    ctx.event_emitter.emit(Event::TurnThinking {
        session_id: session_key.to_string(),
    });

    // Use streaming mode to get partial text updates
    let session_id_clone = session_key.to_string();
    let event_emitter_clone = ctx.event_emitter.clone();

    let response: Result<String> = ctx
        .agent
        .send_message_streaming(
            session_key,
            message,
            &[],
            skill_prompt.as_deref(),
            move |chunk| {
                event_emitter_clone.emit(Event::AssistantPartial {
                    session_id: session_id_clone.clone(),
                    text: chunk,
                });
            },
        )
        .await;

    // Calculate turn duration
    let turn_duration = turn_start_time.elapsed().as_millis() as u64;
    let turn_success = response.is_ok();
    let response_text = response.as_ref().ok().cloned().unwrap_or_default();

    // Handle cancellation specially
    if response.is_err() {
        let err = response.as_ref().err().unwrap();
        if matches!(err, crate::common::Error::Cancelled) {
            // Emit cancellation event
            ctx.event_emitter.emit(Event::TurnCancelled {
                session_id: session_key.to_string(),
            });
            return Err(Error::Cancelled);
        }
        if matches!(err, crate::common::Error::ActionDenied) {
            // Action was denied by user confirmation timeout or explicit denial
            // Emit action denied event - turn completed but tools were not executed
            ctx.event_emitter.emit(Event::ActionDenied {
                session_id: session_key.to_string(),
            });
            // The turn was still successful from the agent's perspective
            // but we return an error to indicate tools weren't executed
            return Err(Error::ActionDenied);
        }
    }

    let response = response?;

    // Generate turn_id for this turn (used for feedback, events, and history)
    let turn_id = uuid::Uuid::new_v4().to_string();

    // Add assistant response to history
    ctx.history_manager
        .add_message(session_key, crate::types::Message::assistant(&response));

    // Emit assistant text event
    ctx.event_emitter.emit(Event::AssistantText {
        session_id: session_key.to_string(),
        turn_id: turn_id.clone(),
        text: response.clone(),
    });

    // Emit turn ended event
    ctx.event_emitter.emit(Event::TurnEnded {
        session_id: session_key.to_string(),
        turn_id: turn_id.clone(),
        response: response.clone(),
    });

    // Record turn in history (with tool executions and token usage)
    let tool_executions = ctx.agent.take_tool_executions();
    let token_usage = ctx.agent.take_token_usage();

    // Emit token usage event if available
    if let Some(ref usage) = token_usage {
        ctx.event_emitter.emit(Event::TurnUsage {
            session_id: session_key.to_string(),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            total_tokens: usage.total_tokens,
        });
    }

    let turn_record = crate::agent::TurnHistoryManager::record_turn_with_id(
        &ctx.turn_history,
        &turn_id,
        session_key,
        &turn_user_message,
        &response_text,
        turn_duration,
        turn_success,
        tool_executions,
        token_usage,
    );

    // Evaluate the turn and store the evaluation
    let evaluation = ctx.self_evaluation_manager.evaluate_turn(&turn_record);

    // Emit self-evaluation event
    ctx.event_emitter.emit(Event::SelfEvaluation {
        session_id: session_key.to_string(),
        turn_id: turn_record.id.clone(),
        overall_score: evaluation.overall_score,
        dimension_scores: evaluation
            .dimension_scores
            .iter()
            .map(|ds| crate::gateway::events::DimensionScoreEvent {
                dimension: ds.dimension.display_name().to_string(),
                score: ds.score,
                reason: ds.reason.clone(),
            })
            .collect(),
        strengths: evaluation.strengths.clone(),
        weaknesses: evaluation.weaknesses.clone(),
    });

    ctx.turn_history.record(turn_record.clone());

    // Store turn_id for response (so client can reference it for feedback)
    let turn_id_for_response = turn_record.id.clone();

    // Update tool pattern learner with the new turn
    if let Some(mut learner) = ctx.tool_pattern_learner.try_write() {
        learner.update_with_turn(&turn_record);
    }

    // Generate and emit turn summary
    let tool_executions_summary: Vec<(String, String, bool, u64)> = turn_record
        .tools
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.output_preview.clone(),
                t.success,
                t.duration_ms,
            )
        })
        .collect();

    let turn_summary = crate::agent::turn_summary::generate_turn_summary(
        session_key,
        &turn_record.id,
        &tool_executions_summary,
        turn_success,
        turn_duration,
    );

    // Record accomplishments from turn summary (before event emission since it moves tool_summaries)
    ctx.session_accomplishments
        .record_from_turn_summary(session_key, &turn_summary);

    ctx.event_emitter.emit(Event::TurnSummary {
        session_id: session_key.to_string(),
        turn_id: turn_record.id.clone(),
        tool_count: turn_summary.tool_count,
        tool_summaries: turn_summary.tool_summaries,
        success: turn_summary.success,
        total_duration_ms: turn_summary.total_duration_ms,
        accomplishment: turn_summary.accomplishment.clone(),
        affected_resources: turn_summary.affected_resources.clone(),
    });

    // Analyze session quality and emit event
    let turns = ctx.turn_history.get_turn_records(session_key);
    let evaluations = ctx.self_evaluation_manager.get_by_session(session_key);
    let quality = ctx
        .session_quality_manager
        .analyze_session(session_key, &turns, &evaluations);

    ctx.event_emitter.emit(Event::SessionQuality {
        session_id: session_key.to_string(),
        quality_score: quality.quality_score,
        turn_count: quality.turn_count,
        task_completion_rate: quality.task_completion_rate,
        tool_success_rate: quality.tool_success_rate,
        rating: quality.rating,
        issue_count: quality.issues.len(),
        suggestions: quality.suggestions,
    });

    // Update context health monitor and emit health event
    let message_count = ctx
        .history_manager
        .get(session_key)
        .map(|h| h.read().get_messages().len())
        .unwrap_or(0);

    let context_composition = crate::agent::context_health::ContextComposition {
        system_prompt_tokens: skill_prompt
            .as_ref()
            .map(|p| ContextManager::estimate_tokens(p))
            .unwrap_or(0),
        skills_tokens: ctx.skill_manager.get_active_skills(session_key).len() * 500, // rough estimate
        history_tokens: ctx
            .history_manager
            .get(session_key)
            .map(|h| {
                let guard = h.read();
                let msgs = guard.get_messages();
                ContextManager::estimate_messages_tokens(msgs)
            })
            .unwrap_or(0),
        memory_tokens: 500, // rough estimate for memory context
        notes_tokens: 200,  // rough estimate for notes
        total_tokens: 0,    // will be calculated
        max_tokens: ctx.context_health_monitor.available_tokens(),
        utilization_pct: 0.0, // will be calculated
    };

    // Calculate total and utilization
    let total = context_composition.system_prompt_tokens
        + context_composition.skills_tokens
        + context_composition.history_tokens
        + context_composition.memory_tokens
        + context_composition.notes_tokens;
    let max_tokens = ctx.context_health_monitor.available_tokens();
    let utilization_pct = if max_tokens > 0 {
        (total as f32 / max_tokens as f32) * 100.0
    } else {
        0.0
    };

    let final_composition = crate::agent::context_health::ContextComposition {
        total_tokens: total,
        utilization_pct,
        ..context_composition
    };

    ctx.context_health_monitor
        .update_composition(final_composition.clone());
    ctx.context_health_monitor
        .set_session(Some(session_key.to_string()));
    ctx.context_health_monitor.record_turn();

    // Generate and emit context health event
    let health_report = ctx.context_health_monitor.generate_report();
    ctx.event_emitter.emit(Event::ContextHealth {
        session_id: session_key.to_string(),
        health_level: format!("{:?}", health_report.health_level),
        health_score: health_report.health_score,
        utilization_pct: health_report.composition.utilization_pct,
        total_tokens: health_report.composition.total_tokens,
        max_tokens: health_report.composition.max_tokens,
        truncation_count: health_report.stats.truncation_count,
        summarization_count: health_report.stats.summarization_count,
        recommendations_count: health_report.recommendations.len(),
    });

    // Emit proactive alert if health is critical or emergency
    let health_level_str = format!("{:?}", health_report.health_level);
    if health_level_str == "Critical" || health_level_str == "Emergency" {
        ctx.emit_proactive_alert(
            "context_health",
            if health_level_str == "Emergency" { "emergency" } else { "critical" },
            &format!("Context Health: {}", health_level_str.to_uppercase()),
            &format!(
                "Session context health is {} (score: {}/100, utilization: {:.1}%). Consider starting a new session.",
                health_level_str,
                health_report.health_score,
                health_report.composition.utilization_pct
            ),
            Some(session_key.to_string()),
        );
    }

    // Update context advisor with current turn data
    {
        let mut advisors = crate::gateway::messages::CONTEXT_ADVISORS.write();
        let advisor = advisors.entry(session_key.to_string()).or_default();
        advisor.set_session(session_key.to_string());
        // Use comprehensive health data integration
        advisor.update_with_health_data(&health_report, message_count);

        // Generate and emit context advice as suggestions
        let advice_list = advisor.generate_advice();
        if !advice_list.is_empty() {
            let suggestions: Vec<_> = advice_list
                .iter()
                .map(|a| crate::agent::Suggestion {
                    id: a.id.clone(),
                    suggestion_type: crate::agent::SuggestionType::Context,
                    title: format!("[{}] {}", a.category, a.title),
                    description: format!("{}\n\n建议: {}", a.explanation, a.suggestion),
                    action_label: "查看详情".to_string(),
                    action_data: None,
                    confidence: (a.severity as f32 / 3.0).clamp(0.3, 1.0),
                    created_at: a.timestamp,
                    triggered_by: Some(vec![a.trigger_pattern.clone()]),
                })
                .collect();

            if !suggestions.is_empty() {
                ctx.event_emitter.emit(Event::SuggestionGenerated {
                    session_id: session_key.to_string(),
                    suggestions,
                });
            }

            // Emit urgent context advice as a separate high-priority event
            let urgent_advice = advisor.get_urgent_advice();
            if !urgent_advice.is_empty() {
                let urgent_items: Vec<_> = urgent_advice
                    .iter()
                    .map(|a| crate::gateway::events::UrgentAdviceItem {
                        id: a.id.clone(),
                        category: a.category.clone(),
                        severity: a.severity,
                        is_urgent: a.is_urgent,
                        title: a.title.clone(),
                        explanation: a.explanation.clone(),
                        suggestion: a.suggestion.clone(),
                        trigger_pattern: a.trigger_pattern.clone(),
                    })
                    .collect();

                ctx.event_emitter.emit(Event::UrgentContextAdvice {
                    session_id: session_key.to_string(),
                    advice: urgent_items,
                });
            }
        }
    }

    // Auto-extract facts from conversation into long-term memory
    // Combine user message and assistant response for analysis
    let conversation_text = format!("{}\n\n{}", message, response);
    let extracted_count = ctx
        .memory_manager
        .auto_extract(&conversation_text, session_key);
    if extracted_count > 0 {
        tracing::debug!(
            session_id = %session_key,
            count = extracted_count,
            "Auto-extracted facts from agent turn"
        );
    }

    // Update conversation summary for this session
    {
        let mut summary_manager = ctx.conversation_summary.write();
        summary_manager.record_turn(session_key, message, &response);
    }

    // Generate proactive suggestions based on conversation context
    let suggestions = {
        let engine = ctx.get_suggestion_engine(session_key);
        let mut engine = engine.write();
        let history = ctx
            .history_manager
            .get(session_key)
            .map(|h| h.read().get_messages().to_vec())
            .unwrap_or_default();
        engine.generate_suggestions(&history, &response)
    };

    // Filter suggestions based on previous feedback (dismissed patterns)
    let filtered_suggestions: Vec<_> = suggestions
        .into_iter()
        .filter(|s| !ctx.suggestion_manager.should_filter(session_key, s))
        .collect();

    // Store suggestions in manager for tracking
    if !filtered_suggestions.is_empty() {
        ctx.suggestion_manager
            .set_suggestions(session_key, filtered_suggestions.clone());
    }

    // Emit suggestion generated event if we have suggestions
    if !filtered_suggestions.is_empty() {
        ctx.event_emitter.emit(Event::SuggestionGenerated {
            session_id: session_key.to_string(),
            suggestions: filtered_suggestions,
        });
    }

    // Generate skill recommendations based on conversation context
    let skill_recommendations = {
        let registry = ctx.skill_manager.skill_registry();
        let recommender = crate::agent::SkillRecommender::new(registry);
        let history = ctx
            .history_manager
            .get(session_key)
            .map(|h| h.read().get_messages().to_vec())
            .unwrap_or_default();
        let history_tuples: Vec<(String, String)> = history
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
            .collect();
        let enabled_skills = ctx.skill_manager.get_active_skills(session_key);
        recommender.recommend_skills(&history_tuples, &enabled_skills)
    };

    // Emit skill recommendations if any
    if !skill_recommendations.is_empty() {
        ctx.event_emitter.emit(Event::SkillRecommended {
            session_id: session_key.to_string(),
            recommendations: skill_recommendations,
        });
    }

    // Trigger background summarization for this session
    // This is non-blocking - runs in background and won't affect response time
    let agent_clone = ctx.agent.clone();
    let session_key_clone = session_key.to_string();
    let history_manager_clone = ctx.history_manager.clone();
    tokio::spawn(async move {
        // Get session history
        if let Some(history) = history_manager_clone.get(&session_key_clone) {
            let messages: Vec<(String, String)> = history
                .read()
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
                .collect();

            // Attempt to summarize and record (will fail gracefully if conditions not met)
            if let Err(e) = agent_clone
                .summarize_and_record(&session_key_clone, &messages)
                .await
            {
                // Summarization failure is non-critical, just log
                tracing::debug!(session_id = %session_key_clone, error = %e, "Summarization skipped");
            }
        }
    });

    // Record skill activations for this turn
    // Success = got a response (even if some tools failed, the agent completed its turn)
    let active_skills = ctx.skill_manager.get_active_skills(session_key);
    let turn_success = !response.is_empty();
    // Check if any accomplishment was recorded for this session
    let had_accomplishment = ctx
        .session_accomplishments
        .get_summary(session_key)
        .map(|s| s.stats.total_count > 0)
        .unwrap_or(false);

    ctx.skill_tracker.record_turn_skills(
        &turn_id_for_response,
        session_key,
        &active_skills,
        turn_success,
        had_accomplishment,
    );

    // Record skill synergy data for this turn
    ctx.skill_synergy
        .record_turn(&active_skills, turn_success, had_accomplishment);

    Ok(serde_json::json!({
        "text": response,
        "turn_id": turn_id_for_response
    }))
}

/// Handle agent.spawn (create a new isolated session)
async fn handle_agent_spawn(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    use crate::gateway::session::{Session, SessionKind};

    // Extract optional label from params
    let label = params
        .get("label")
        .and_then(|v| v.as_str())
        .map(String::from);

    // Create new isolated session
    let mut session = Session::new(SessionKind::Isolated);
    if let Some(ref l) = label {
        session = session.with_label(l);
    }

    let session_id = session.id.clone();

    // Register session with session manager
    ctx.session_manager.create(session);

    // Ensure history manager has an entry for this session
    let _ = ctx.history_manager.get_or_create(&session_id);

    info!(session_id = %session_id, kind = "isolated", "Created new session");

    Ok(serde_json::json!({
        "session_id": session_id,
        "label": label,
        "kind": "isolated"
    }))
}

/// Handle exec
async fn handle_exec(
    request_id: RequestId,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let command = params
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("command required".to_string()))?;

    let timeout = params
        .get("timeout")
        .and_then(|v| v.as_u64())
        .unwrap_or(30000);

    info!(request_id = %request_id, command = %command, timeout_ms = %timeout, "Executing command");

    // Execute command using tokio
    let output = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .output()
        .await?;

    Ok(serde_json::json!({
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
        "exitCode": output.status.code().unwrap_or(-1),
    }))
}

/// Handle tools.list
async fn handle_tools_list(_id: Option<String>) -> Result<serde_json::Value> {
    let tools = TOOL_EXECUTOR.list_tools();
    Ok(serde_json::json!({ "tools": tools }))
}

/// Handle tools.execute
async fn handle_tool_execute(
    request_id: RequestId,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let tool_name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("tool name required".to_string()))?;

    let tool_input = params
        .get("input")
        .cloned()
        .unwrap_or(serde_json::Value::Null);

    debug!("[{}] Tool execute: {}", request_id, tool_name);

    let result = TOOL_EXECUTOR.execute(tool_name, tool_input).await;

    Ok(serde_json::json!({
        "success": result.success,
        "output": result.output,
        "error": result.error
    }))
}

/// Handle status
async fn handle_status(ctx: &HandlerContext, _id: Option<String>) -> Result<serde_json::Value> {
    let config = ctx.config.read();
    let agent_config = &config.agent;

    Ok(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "model": agent_config.model,
        "sessions": ctx.session_manager.list().len(),
    }))
}

/// Handle agent.circuit_breaker - get AI provider circuit breaker state
async fn handle_agent_circuit_breaker(
    ctx: &HandlerContext,
    _id: Option<String>,
) -> Result<serde_json::Value> {
    use crate::agent::retry::CircuitState;

    let state = ctx.agent.circuit_breaker_state();
    let state_str = match state {
        CircuitState::Closed => "closed",
        CircuitState::Open => "open",
        CircuitState::HalfOpen => "half_open",
    };

    Ok(serde_json::json!({
        "state": state_str,
    }))
}

/// Handle task.create - create a new background task
async fn handle_task_create(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let description = params
        .get("description")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("description required".to_string()))?;

    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let task_handle = ctx.task_manager.create_task(description, session_id).await;
    let task = task_handle.read();

    let summary = crate::agent::TaskSummary::from(&*task);

    info!(task_id = %task.id, description = %description, "Created task");

    Ok(serde_json::json!({
        "task": {
            "id": task.id,
            "description": task.description,
            "sessionId": task.session_id,
            "state": task.state.as_str(),
            "createdAt": task.created_at.to_rfc3339(),
        },
        "summary": summary,
    }))
}

/// Handle task.list - list all tasks
async fn handle_task_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let state_filter = params
        .get("state")
        .and_then(|v| v.as_str())
        .and_then(|s| match s {
            "pending" => Some(crate::agent::TaskState::Pending),
            "running" => Some(crate::agent::TaskState::Running),
            "completed" => Some(crate::agent::TaskState::Completed),
            "failed" => Some(crate::agent::TaskState::Failed),
            "cancelled" => Some(crate::agent::TaskState::Cancelled),
            _ => None,
        });

    let tasks = ctx.task_manager.list_tasks(state_filter).await;
    let counts = ctx.task_manager.task_counts().await;

    Ok(serde_json::json!({
        "tasks": tasks,
        "counts": {
            "pending": counts.get(&crate::agent::TaskState::Pending).unwrap_or(&0),
            "running": counts.get(&crate::agent::TaskState::Running).unwrap_or(&0),
            "completed": counts.get(&crate::agent::TaskState::Completed).unwrap_or(&0),
            "failed": counts.get(&crate::agent::TaskState::Failed).unwrap_or(&0),
            "cancelled": counts.get(&crate::agent::TaskState::Cancelled).unwrap_or(&0),
        },
    }))
}

/// Handle task.get - get task details
async fn handle_task_get(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let task_id = params
        .get("taskId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("taskId required".to_string()))?;

    let task_handle = ctx
        .task_manager
        .get_task(task_id)
        .await
        .ok_or_else(|| Error::Protocol(format!("Task not found: {}", task_id)))?;

    let task = task_handle.read();

    Ok(serde_json::json!({
        "task": {
            "id": task.id,
            "description": task.description,
            "sessionId": task.session_id,
            "state": task.state.as_str(),
            "steps": task.steps,
            "result": task.result,
            "error": task.error,
            "createdAt": task.created_at.to_rfc3339(),
            "startedAt": task.started_at.map(|t| t.to_rfc3339()),
            "completedAt": task.completed_at.map(|t| t.to_rfc3339()),
            "progressPercent": task.progress_percent(),
            "metadata": task.metadata,
        }
    }))
}

/// Handle task.start - start a pending task
async fn handle_task_start(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let task_id = params
        .get("taskId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("taskId required".to_string()))?;

    ctx.task_manager.start_task(task_id).await?;

    info!(task_id = %task_id, "Started task");

    Ok(serde_json::json!({
        "success": true,
        "taskId": task_id,
    }))
}

/// Handle task.cancel - cancel a running task
async fn handle_task_cancel(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let task_id = params
        .get("taskId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("taskId required".to_string()))?;

    let cancelled = ctx.task_manager.cancel_task(task_id).await?;

    info!(task_id = %task_id, cancelled = %cancelled, "Cancelled task");

    Ok(serde_json::json!({
        "success": true,
        "taskId": task_id,
        "cancelled": cancelled,
    }))
}

/// Handle task.remove - remove a completed task
async fn handle_task_remove(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let task_id = params
        .get("taskId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("taskId required".to_string()))?;

    let removed = ctx.task_manager.remove_task(task_id).await;

    if removed.is_some() {
        info!(task_id = %task_id, "Removed task");
    }

    Ok(serde_json::json!({
        "success": removed.is_some(),
        "taskId": task_id,
    }))
}

/// Handle scheduled.create - create a new scheduled task
async fn handle_scheduled_create(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("name required".to_string()))?;

    let schedule_type = params
        .get("scheduleType")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleType required (cron or interval)".to_string()))?;

    let task_description = params
        .get("taskDescription")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("taskDescription required".to_string()))?;

    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let schedule_id = match schedule_type {
        "cron" => {
            let cron_expression = params
                .get("cronExpression")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    Error::Protocol("cronExpression required for cron schedule".to_string())
                })?;

            let handle = ctx
                .scheduler
                .add_cron(name, cron_expression, task_description, session_id)
                .map_err(Error::Protocol)?;
            let id = handle.read().id.clone();
            id
        }
        "interval" => {
            let interval_seconds = params
                .get("intervalSeconds")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| {
                    Error::Protocol("intervalSeconds required for interval schedule".to_string())
                })?;

            let handle =
                ctx.scheduler
                    .add_interval(name, interval_seconds, task_description, session_id);
            let id = handle.read().id.clone();
            id
        }
        _ => {
            return Err(Error::Protocol(format!(
                "Invalid scheduleType: {}. Must be 'cron' or 'interval'",
                schedule_type
            )))
        }
    };

    let schedule = ctx.scheduler.get(&schedule_id).ok_or_else(|| {
        Error::Protocol(format!("Failed to get created schedule: {}", schedule_id))
    })?;
    let st = schedule.read();
    let summary = crate::agent::ScheduledTaskSummary::from(&*st);

    info!(schedule_id = %schedule_id, name = %name, schedule_type = %schedule_type, "Created scheduled task");

    Ok(serde_json::json!({
        "schedule": {
            "id": schedule_id,
            "name": st.name,
            "scheduleType": st.schedule_type.as_str(),
            "cronExpression": st.cron_expression,
            "intervalSeconds": st.interval_seconds,
            "taskDescription": st.task_description,
            "sessionId": st.session_id,
            "enabled": st.enabled,
            "paused": st.paused,
            "nextRunAt": st.next_run_at.map(|t| t.to_rfc3339()),
            "lastRunAt": st.last_run_at.map(|t| t.to_rfc3339()),
            "runCount": st.run_count,
            "createdAt": st.created_at.to_rfc3339(),
        },
        "summary": summary,
    }))
}

/// Handle scheduled.list - list all scheduled tasks
async fn handle_scheduled_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    _params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedules = ctx.scheduler.list();

    Ok(serde_json::json!({
        "schedules": schedules,
        "count": schedules.len(),
    }))
}

/// Handle scheduled.get - get a scheduled task by ID
async fn handle_scheduled_get(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    let schedule = ctx
        .scheduler
        .get(schedule_id)
        .ok_or_else(|| Error::Protocol(format!("Schedule not found: {}", schedule_id)))?;

    let st = schedule.read();

    Ok(serde_json::json!({
        "schedule": {
            "id": st.id,
            "name": st.name,
            "scheduleType": st.schedule_type.as_str(),
            "cronExpression": st.cron_expression,
            "intervalSeconds": st.interval_seconds,
            "taskDescription": st.task_description,
            "sessionId": st.session_id,
            "enabled": st.enabled,
            "paused": st.paused,
            "nextRunAt": st.next_run_at.map(|t| t.to_rfc3339()),
            "lastRunAt": st.last_run_at.map(|t| t.to_rfc3339()),
            "runCount": st.run_count,
            "lastTaskId": st.last_task_id,
            "createdAt": st.created_at.to_rfc3339(),
            "updatedAt": st.updated_at.to_rfc3339(),
        }
    }))
}

/// Handle scheduled.pause - pause a scheduled task
async fn handle_scheduled_pause(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    ctx.scheduler.pause(schedule_id).map_err(Error::Protocol)?;

    info!(schedule_id = %schedule_id, "Paused scheduled task");

    Ok(serde_json::json!({
        "success": true,
        "scheduleId": schedule_id,
    }))
}

/// Handle scheduled.resume - resume a paused scheduled task
async fn handle_scheduled_resume(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    ctx.scheduler.resume(schedule_id).map_err(Error::Protocol)?;

    info!(schedule_id = %schedule_id, "Resumed scheduled task");

    Ok(serde_json::json!({
        "success": true,
        "scheduleId": schedule_id,
    }))
}

/// Handle scheduled.delete - delete a scheduled task
async fn handle_scheduled_delete(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    let removed = ctx.scheduler.delete(schedule_id);

    if removed.is_some() {
        info!(schedule_id = %schedule_id, "Deleted scheduled task");
    }

    Ok(serde_json::json!({
        "success": removed.is_some(),
        "scheduleId": schedule_id,
    }))
}

/// Handle scheduled.enable - enable a disabled scheduled task
async fn handle_scheduled_enable(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    ctx.scheduler.enable(schedule_id).map_err(Error::Protocol)?;

    info!(schedule_id = %schedule_id, "Enabled scheduled task");

    Ok(serde_json::json!({
        "success": true,
        "scheduleId": schedule_id,
    }))
}

/// Handle scheduled.disable - disable a scheduled task
async fn handle_scheduled_disable(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    ctx.scheduler
        .disable(schedule_id)
        .map_err(Error::Protocol)?;

    info!(schedule_id = %schedule_id, "Disabled scheduled task");

    Ok(serde_json::json!({
        "success": true,
        "scheduleId": schedule_id,
    }))
}

/// Handle scheduled.fire_now - manually trigger a scheduled task
async fn handle_scheduled_fire_now(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let schedule_id = params
        .get("scheduleId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("scheduleId required".to_string()))?;

    ctx.scheduler
        .fire_now(schedule_id)
        .await
        .map_err(Error::Protocol)?;

    info!(schedule_id = %schedule_id, "Manually fired scheduled task");

    Ok(serde_json::json!({
        "success": true,
        "scheduleId": schedule_id,
    }))
}

/// Handle session.notes.list - list all notes for a session
async fn handle_session_notes_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;

    let notes = ctx.session_notes.list_summaries(session_id);

    Ok(serde_json::json!({
        "sessionId": session_id,
        "notes": notes,
        "count": notes.len(),
    }))
}

/// Handle session.notes.add - add a note to a session
async fn handle_session_notes_add(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;
    let content = params
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("content required".to_string()))?;

    let note = ctx.session_notes.add(session_id, content);

    Ok(serde_json::json!({
        "note": note,
        "success": true,
    }))
}

/// Handle session.notes.update - update a note
async fn handle_session_notes_update(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;
    let note_id = params
        .get("noteId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("noteId required".to_string()))?;

    let update = crate::agent::session_notes::SessionNoteUpdate {
        content: params
            .get("content")
            .and_then(|v| v.as_str())
            .map(String::from),
        pinned: params.get("pinned").and_then(|v| v.as_bool()),
        tags: params.get("tags").and_then(|v| {
            v.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
        }),
    };

    match ctx.session_notes.update(session_id, note_id, update) {
        Some(note) => Ok(serde_json::json!({
            "note": note,
            "success": true,
        })),
        None => Err(Error::Protocol("Note not found".to_string())),
    }
}

/// Handle session.notes.delete - delete a note
async fn handle_session_notes_delete(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;
    let note_id = params
        .get("noteId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("noteId required".to_string()))?;

    let deleted = ctx.session_notes.delete(session_id, note_id);

    Ok(serde_json::json!({
        "success": deleted,
        "sessionId": session_id,
        "noteId": note_id,
    }))
}

/// Handle session.suggestions.list - list suggestions for a session
async fn handle_session_suggestions_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;

    let suggestions = ctx.suggestion_manager.list_summaries(session_id);

    Ok(serde_json::json!({
        "sessionId": session_id,
        "suggestions": suggestions,
        "count": suggestions.len(),
    }))
}

/// Handle session.suggestions.accept - accept a suggestion
async fn handle_session_suggestions_accept(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;
    let suggestion_id = params
        .get("suggestionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("suggestionId required".to_string()))?;

    match ctx.suggestion_manager.accept(session_id, suggestion_id) {
        Some(suggestion) => {
            // Emit event
            ctx.event_emitter.emit(Event::SuggestionAccepted {
                session_id: session_id.to_string(),
                suggestion_id: suggestion_id.to_string(),
                suggestion_type: format!("{:?}", suggestion.suggestion_type),
            });
            Ok(serde_json::json!({
                "success": true,
                "sessionId": session_id,
                "suggestionId": suggestion_id,
                "suggestion": suggestion,
            }))
        }
        None => Err(Error::Protocol("Suggestion not found".to_string())),
    }
}

/// Handle session.suggestions.dismiss - dismiss a suggestion
async fn handle_session_suggestions_dismiss(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("sessionId required".to_string()))?;
    let suggestion_id = params
        .get("suggestionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Protocol("suggestionId required".to_string()))?;

    let dismissed = ctx.suggestion_manager.dismiss(session_id, suggestion_id);

    if dismissed {
        // Emit event
        ctx.event_emitter.emit(Event::SuggestionDismissed {
            session_id: session_id.to_string(),
            suggestion_id: suggestion_id.to_string(),
        });
    }

    Ok(serde_json::json!({
        "success": dismissed,
        "sessionId": session_id,
        "suggestionId": suggestion_id,
    }))
}

// ============================================================================
// Summarizer Configuration and History Handlers
// ============================================================================

/// Handle summarizer.config.get - Get current summarizer configuration
async fn handle_summarizer_config_get(
    ctx: &HandlerContext,
    _id: Option<String>,
    _params: serde_json::Value,
) -> Result<serde_json::Value> {
    let config = ctx.agent.get_summarizer_config();
    Ok(serde_json::json!({
        "config": {
            "minMessages": config.min_messages,
            "tokenThreshold": config.token_threshold,
            "enabled": config.enabled,
        }
    }))
}

/// Handle summarizer.config.set - Update summarizer configuration
async fn handle_summarizer_config_set(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let min_messages = params
        .get("minMessages")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let token_threshold = params
        .get("tokenThreshold")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let enabled = params.get("enabled").and_then(|v| v.as_bool());

    let updated = ctx
        .agent
        .update_summarizer_config(min_messages, token_threshold, enabled);

    Ok(serde_json::json!({
        "config": {
            "minMessages": updated.min_messages,
            "tokenThreshold": updated.token_threshold,
            "enabled": updated.enabled,
        }
    }))
}

/// Handle summarizer.history.list - Get recent summary history
async fn handle_summarizer_history_list(
    ctx: &HandlerContext,
    _id: Option<String>,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let limit: usize = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(100);

    let history = ctx.agent.get_summary_history(limit);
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

    Ok(serde_json::json!({
        "entries": entries,
        "count": entries.len(),
    }))
}

/// Handle summarizer.stats - Get summary statistics
async fn handle_summarizer_stats(
    ctx: &HandlerContext,
    _id: Option<String>,
    _params: serde_json::Value,
) -> Result<serde_json::Value> {
    let stats = ctx.agent.get_summary_stats();
    Ok(serde_json::json!({
        "stats": {
            "totalSummaries": stats.total_summaries,
            "totalMessagesSummarized": stats.total_messages_summarized,
            "avgCompressionRatio": stats.avg_compression_ratio,
            "sessionsCount": stats.sessions_count,
        }
    }))
}

/// Handle shutdown
async fn handle_shutdown(ctx: &HandlerContext, _id: Option<String>) -> Result<serde_json::Value> {
    info!("Gateway shutdown requested");
    let _ = ctx.shutdown_tx.send(());
    Ok(serde_json::json!({ "shuttingDown": true }))
}
