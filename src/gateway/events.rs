//! Event system module

use crate::agent::scheduled_task::ScheduledTaskSummary;
use crate::agent::skill_recommender::SkillRecommendation;
use crate::agent::suggestion::Suggestion;
use crate::agent::task::TaskSummary;
use crate::agent::turn_log::{TurnLogEntry, TurnLogSummary};
use crate::agent::turn_summary::ToolExecutionSummary;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// Tool call info for action plan preview
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallPreview {
    /// Unique ID for the tool call
    pub id: String,
    /// Name of the tool
    pub name: String,
    /// Arguments to the tool (JSON)
    pub input: serde_json::Value,
}

/// Event types for real-time streaming
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum Event {
    /// Turn started (agent beginning to process a message)
    #[serde(rename = "turn.started")]
    TurnStarted { session_id: String, message: String },

    /// Agent is thinking
    #[serde(rename = "turn.thinking")]
    TurnThinking { session_id: String },

    /// Turn completed
    #[serde(rename = "turn.ended")]
    TurnEnded {
        session_id: String,
        turn_id: String,
        response: String,
    },

    /// Turn token usage - emitted after a turn completes with token usage info
    #[serde(rename = "turn.usage")]
    TurnUsage {
        session_id: String,
        input_tokens: u32,
        output_tokens: u32,
        total_tokens: u32,
    },

    /// Context was summarized - emitted when AI summarizes conversation history
    #[serde(rename = "context.summarized")]
    ContextSummarized {
        session_id: String,
        /// Number of messages that were summarized
        messages_summarized: usize,
        /// Original token count before summarization
        original_tokens: usize,
        /// Token count of the summary
        summary_tokens: usize,
        /// Compression ratio (summary_tokens / original_tokens)
        compression_ratio: f32,
    },

    /// Turn summary - concise summary of what was accomplished in the turn
    #[serde(rename = "turn.summary")]
    TurnSummary {
        session_id: String,
        turn_id: String,
        tool_count: usize,
        tool_summaries: Vec<ToolExecutionSummary>,
        success: bool,
        total_duration_ms: u64,
        accomplishment: String,
        affected_resources: Vec<String>,
    },

    /// Turn was cancelled
    #[serde(rename = "turn.cancelled")]
    TurnCancelled { session_id: String },

    /// Assistant sent text
    #[serde(rename = "assistant.text")]
    AssistantText {
        session_id: String,
        turn_id: String,
        text: String,
    },

    /// Assistant is sending partial/streaming text (incremental update)
    #[serde(rename = "assistant.partial")]
    AssistantPartial { session_id: String, text: String },

    /// Assistant used a tool
    #[serde(rename = "assistant.tool_use")]
    AssistantToolUse {
        session_id: String,
        tool: String,
        input: serde_json::Value,
    },

    /// Action plan preview - shows all planned tool calls before execution
    #[serde(rename = "action.plan_preview")]
    ActionPlanPreview {
        session_id: String,
        tools: Vec<ToolCallPreview>,
    },

    /// Action plan confirmation request - agent waiting for user to confirm tool execution
    /// This indicates the agent has planned tools and is waiting for confirmation.
    /// The client should call session.confirm_action to confirm or cancel.
    #[serde(rename = "action.plan_confirm")]
    ActionPlanConfirm {
        session_id: String,
        plan_id: String,
        tools: Vec<ToolCallPreview>,
    },

    /// Tool result
    #[serde(rename = "tool_result")]
    ToolResult {
        session_id: String,
        tool_call_id: String,
        output: String,
    },

    /// Turn execution log was updated (new action recorded)
    #[serde(rename = "turn.log_updated")]
    TurnLogUpdated {
        session_id: String,
        entry: TurnLogEntry,
    },

    /// Turn execution log was completed
    #[serde(rename = "turn.log_completed")]
    TurnLogCompleted {
        session_id: String,
        summary: TurnLogSummary,
    },

    /// Session created
    #[serde(rename = "session.created")]
    SessionCreated { session_id: String, kind: String },

    /// Session ended
    #[serde(rename = "session.ended")]
    SessionEnded { session_id: String },

    /// Task created
    #[serde(rename = "task.created")]
    TaskCreated {
        task_id: String,
        summary: TaskSummary,
    },

    /// Task started
    #[serde(rename = "task.started")]
    TaskStarted { task_id: String },

    /// Task progress update
    #[serde(rename = "task.progress")]
    TaskProgress {
        task_id: String,
        step: usize,
        total_steps: usize,
        message: String,
    },

    /// Task completed successfully
    #[serde(rename = "task.completed")]
    TaskCompleted { task_id: String, result: String },

    /// Task failed
    #[serde(rename = "task.failed")]
    TaskFailed { task_id: String, error: String },

    /// Task cancelled
    #[serde(rename = "task.cancelled")]
    TaskCancelled { task_id: String },

    /// Scheduled task created
    #[serde(rename = "scheduled.created")]
    ScheduledTaskCreated {
        schedule_id: String,
        summary: ScheduledTaskSummary,
    },

    /// Scheduled task fired (triggered)
    #[serde(rename = "scheduled.fired")]
    ScheduledTaskFired {
        schedule_id: String,
        schedule_name: String,
        task_description: String,
        session_id: String,
        run_count: u64,
    },

    /// Scheduled task failed to start
    #[serde(rename = "scheduled.failed")]
    ScheduledTaskFailed { schedule_id: String, error: String },

    /// Scheduled task updated (pause/resume/enable/disable)
    #[serde(rename = "scheduled.updated")]
    ScheduledTaskUpdated { schedule_id: String },

    /// Scheduled task deleted
    #[serde(rename = "scheduled.deleted")]
    ScheduledTaskDeleted { schedule_id: String },

    /// Suggestions generated for a session
    #[serde(rename = "suggestion.generated")]
    SuggestionGenerated {
        session_id: String,
        suggestions: Vec<Suggestion>,
    },

    /// Suggestion was accepted by user
    #[serde(rename = "suggestion.accepted")]
    SuggestionAccepted {
        session_id: String,
        suggestion_id: String,
        suggestion_type: String,
    },

    /// Suggestion was dismissed by user
    #[serde(rename = "suggestion.dismissed")]
    SuggestionDismissed {
        session_id: String,
        suggestion_id: String,
    },

    /// Skill was recommended based on conversation context
    #[serde(rename = "skill.recommended")]
    SkillRecommended {
        session_id: String,
        recommendations: Vec<SkillRecommendation>,
    },

    /// Error occurred
    #[serde(rename = "error")]
    Error { session_id: String, message: String },

    /// Status update
    #[serde(rename = "status")]
    Status { message: String },

    /// Heartbeat to keep connections alive
    #[serde(rename = "heartbeat")]
    Heartbeat { timestamp: i64 },

    /// Action plan was denied by user (confirmation timeout or explicit denial)
    #[serde(rename = "action.denied")]
    ActionDenied { session_id: String },

    /// Agent self-evaluation completed after a turn
    #[serde(rename = "agent.self_evaluation")]
    SelfEvaluation {
        session_id: String,
        turn_id: String,
        overall_score: f64,
        dimension_scores: Vec<DimensionScoreEvent>,
        strengths: Vec<String>,
        weaknesses: Vec<String>,
    },

    /// Session quality analysis updated (periodic or after turn)
    #[serde(rename = "session.quality")]
    SessionQuality {
        session_id: String,
        quality_score: f64,
        turn_count: u32,
        task_completion_rate: f64,
        tool_success_rate: f64,
        rating: u8,
        issue_count: usize,
        suggestions: Vec<String>,
    },

    /// Execution safety warning - approaching limit
    #[serde(rename = "execution.warning")]
    ExecutionSafetyWarning {
        session_id: String,
        consecutive_turns: usize,
        max_turns: usize,
        warning_threshold: usize,
    },

    /// Execution safety halted - limit reached
    #[serde(rename = "execution.halted")]
    ExecutionSafetyHalted {
        session_id: String,
        consecutive_turns: usize,
        action_taken: String,
    },

    /// Performance insights generated - actionable recommendations for agent improvement
    #[serde(rename = "agent.performance_insights")]
    PerformanceInsights {
        session_id: String,
        /// Generated insights
        insights: Vec<PerformanceInsightEvent>,
        /// Tool efficiency summary
        tool_efficiency: ToolEfficiencyEvent,
        /// Quality trend
        quality_trend: QualityTrendEvent,
        /// Turns analyzed
        turns_analyzed: u64,
    },

    /// Context health updated - periodic or after compression events
    #[serde(rename = "context.health")]
    ContextHealth {
        session_id: String,
        /// Health level (healthy/warning/critical/emergency)
        health_level: String,
        /// Overall health score (0-100)
        health_score: u8,
        /// Context utilization percentage
        utilization_pct: f32,
        /// Total tokens in context
        total_tokens: usize,
        /// Max tokens available
        max_tokens: usize,
        /// Truncation count
        truncation_count: usize,
        /// Summarization count
        summarization_count: usize,
        /// Recommendations count
        recommendations_count: usize,
    },

    /// Urgent context advice - high severity advice that needs immediate attention
    #[serde(rename = "context.urgent_advice")]
    UrgentContextAdvice {
        session_id: String,
        /// List of urgent advice items
        advice: Vec<UrgentAdviceItem>,
    },

    /// Feedback trend analysis - periodic analysis of user feedback trends
    #[serde(rename = "feedback.trend")]
    FeedbackTrend {
        session_id: String,
        /// Overall trend direction
        trend_direction: String,
        /// Trend strength (0.0 to 1.0)
        trend_strength: f32,
        /// Summary text
        summary: String,
        /// Periods analyzed
        periods_analyzed: u32,
        /// Total feedback analyzed
        total_feedback_analyzed: u32,
        /// Issue patterns detected
        issue_patterns: Vec<FeedbackIssuePatternEvent>,
    },

    /// Skill tracker effectiveness update - emitted when skill tracking data is updated
    #[serde(rename = "skill.tracker")]
    SkillTrackerEffectiveness {
        session_id: String,
        /// Most effective skill
        most_effective_skill: Option<String>,
        /// Least effective skill
        least_effective_skill: Option<String>,
        /// Top insights
        insights: Vec<SkillTrackerInsightEvent>,
        /// Total turns tracked
        total_turns_tracked: usize,
    },

    /// Proactive alert - agent proactively alerts user about important events
    #[serde(rename = "agent.alert")]
    ProactiveAlert {
        /// Alert ID
        id: String,
        /// Alert category
        category: String,
        /// Alert severity
        severity: String,
        /// Alert title
        title: String,
        /// Alert message
        message: String,
        /// Session ID this alert is related to (if applicable)
        session_id: Option<String>,
        /// When this alert was created (Unix timestamp)
        created_at: u64,
    },
}

/// Performance insight for events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceInsightEvent {
    /// Insight ID
    pub id: String,
    /// Category
    pub category: String,
    /// Severity
    pub severity: String,
    /// Title
    pub title: String,
    /// Description
    pub description: String,
    /// Suggestions
    pub suggestions: Vec<String>,
}

/// Tool efficiency summary for events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolEfficiencyEvent {
    /// Most efficient tool
    pub most_efficient_tool: Option<String>,
    /// Least efficient tool
    pub least_efficient_tool: Option<String>,
    /// Problematic tools (high failure rate)
    pub problematic_tools: Vec<String>,
    /// Average tools per turn
    pub avg_tools_per_turn: f64,
    /// Most used tool
    pub most_used_tool: Option<String>,
}

/// Quality trend for events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityTrendEvent {
    /// Current quality score (0-100)
    pub current_score: f64,
    /// Previous period score
    pub previous_score: f64,
    /// Trend direction (improving/declining/stable)
    pub trend_direction: String,
    /// Trend magnitude (percentage change)
    pub trend_magnitude: f64,
}

/// Dimension score for self-evaluation events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionScoreEvent {
    /// Dimension name
    pub dimension: String,
    /// Score from 0.0 to 1.0
    pub score: f64,
    /// Reason for this score
    pub reason: String,
}

/// Urgent advice item for urgent context advice events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrgentAdviceItem {
    /// Advice ID
    pub id: String,
    /// Category
    pub category: String,
    /// Severity (1-3, with 3 being most severe)
    pub severity: u8,
    /// Whether this is marked as urgent
    pub is_urgent: bool,
    /// Title
    pub title: String,
    /// Explanation
    pub explanation: String,
    /// Suggestion
    pub suggestion: String,
    /// Trigger pattern that caused this advice
    pub trigger_pattern: String,
}

/// Feedback issue pattern for trend events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackIssuePatternEvent {
    /// Issue type
    pub issue_type: String,
    /// Display name
    pub display_name: String,
    /// Emoji
    pub emoji: String,
    /// Occurrence count
    pub occurrence_count: u32,
    /// Suggested behavior change
    pub suggestion: String,
}

/// Skill tracker insight for events
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillTrackerInsightEvent {
    /// Skill name
    pub skill_name: String,
    /// Insight type
    pub insight_type: String,
    /// Description
    pub description: String,
    /// Effectiveness score
    pub effectiveness: f32,
    /// Recommendation
    pub recommendation: String,
}

/// Event emitter for broadcasting events
pub struct EventEmitter {
    sender: broadcast::Sender<Event>,
}

impl EventEmitter {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(100);
        Self { sender }
    }

    /// Emit an event
    pub fn emit(&self, event: Event) {
        let _ = self.sender.send(event);
    }

    /// Subscribe to events
    #[allow(dead_code)]
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.sender.subscribe()
    }

    /// Get subscriber count
    #[allow(dead_code)]
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for EventEmitter {
    fn default() -> Self {
        Self::new()
    }
}
