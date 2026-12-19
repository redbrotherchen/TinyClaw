//! Agent module - AI model client and tool execution

pub mod client;
pub mod context;
pub mod context_advisor;
pub mod context_health;
pub mod context_manager;
pub mod context_summarizer;
pub mod conversation_summary;
pub mod error_recovery;
pub mod execution_safety;
pub mod feedback_trend;
pub mod memory;
pub mod memory_extractor;
pub mod performance_insights;
pub mod proactive_alerts;
pub mod provider;
pub mod retry;
pub mod runtime;
pub mod scheduled_task;
pub mod scheduler;
pub mod self_evaluation;
pub mod session_accomplishments;
pub mod session_notes;
pub mod session_profiles;
pub mod session_quality;
pub mod skill;
pub mod skill_manager;
pub mod skill_recommender;
pub mod skill_registry;
pub mod skill_synergy;
pub mod skill_tracker;
pub mod suggestion;
pub mod suggestion_manager;
pub mod task;
pub mod task_manager;
pub mod tool_pattern_learner;
pub mod tool_result_formatter;
pub mod tool_sequence_advisor;
pub mod tool_strategy;
pub mod tools;
pub mod turn_feedback;
pub mod turn_history;
pub mod turn_log;
pub mod turn_summary;

pub use client::Agent;
#[allow(unused_imports)]
pub use context_advisor::{ContextAdvice, ContextAdvisor, ContextAdvisorStats, PatternType};
#[allow(unused_imports)]
pub use context_health::{
    CompressionEvent, CompressionEventType, ContextComposition, ContextHealthLevel,
    ContextHealthMonitor, ContextHealthReport, ContextHealthStats, HealthRecommendation,
};
#[allow(unused_imports)]
pub use context_summarizer::{
    ContextSummarizer, ContextSummary, SummarizerConfig, SummaryHistory, SummaryHistoryEntry,
    SummaryHistoryManager, SummaryHistoryStats,
};
#[allow(unused_imports)]
pub use conversation_summary::{ConversationSummary, ConversationSummaryManager};
#[allow(unused_imports)]
pub use execution_safety::{
    ExecutionSafetyConfig, ExecutionSafetyManager, ExecutionSafetyState, ExecutionSafetyStats,
    SafetyAction, SafetyCheckResult,
};
#[allow(unused_imports)]
pub use feedback_trend::{
    FeedbackIssuePattern, FeedbackPeriodStats, FeedbackTrendAnalysis, FeedbackTrendAnalyzer,
    IssueType, TrendDirection,
};
#[allow(unused_imports)]
pub use memory::{FactCategory, MemoryFact, MemoryFactSummary, MemoryManager};
#[allow(unused_imports)]
pub use performance_insights::{
    InsightCategory, InsightSeverity, PerformanceAnalysis, PerformanceInsight,
    PerformanceInsightsEngine, QualityTrend, ToolEfficiencySummary, ToolPattern,
};
#[allow(unused_imports)]
pub use proactive_alerts::{
    AlertCategory, AlertRule, AlertSeverity, ProactiveAlert, ProactiveAlertManager,
    ProactiveAlertStats,
};
#[allow(unused_imports)]
pub use scheduled_task::ScheduleType;
pub use scheduled_task::ScheduledTaskSummary;
pub use scheduler::Scheduler;
#[allow(unused_imports)]
pub use self_evaluation::{
    DimensionScore, EvaluationDimension, SelfEvaluation, SelfEvaluationEngine,
    SelfEvaluationManager, SelfEvaluationStats, SelfEvaluationSummary,
};
#[allow(unused_imports)]
pub use session_accomplishments::{
    Accomplishment, AccomplishmentType, SessionAccomplishmentStats, SessionAccomplishmentSummary,
    SessionAccomplishments, SessionAccomplishmentsManager,
};
#[allow(unused_imports)]
pub use session_notes::{SessionNote, SessionNoteSummary};
pub use session_notes::{SessionNoteUpdate, SessionNotesManager};
#[allow(unused_imports)]
pub use session_profiles::{
    SessionColor, SessionProfile, SessionProfileManager, SessionProfileSummary,
};
#[allow(unused_imports)]
pub use session_quality::{
    DetectedIssue, QualityIssue, SessionQuality, SessionQualityAnalyzer, SessionQualityManager,
    SessionQualitySummary,
};
pub use skill::Skill;
#[allow(unused_imports)]
pub use skill::SkillTemplate;
pub use skill_manager::SessionSkillManager;
#[allow(unused_imports)]
pub use skill_recommender::{SkillRecommendation, SkillRecommender};
pub use skill_registry::SkillRegistry;
#[allow(unused_imports)]
pub use skill_synergy::{
    SkillPairStats, SkillSynergyAnalysis, SkillSynergyAnalyzer, SkillSynergySummary,
    SynergyInsight, SynergyPattern, SynergyRecommendation, SynergyScore,
};
#[allow(unused_imports)]
pub use skill_tracker::{
    SkillEffectivenessReport, SkillInsight, SkillInsightType, SkillStats, SkillTracker,
    SkillTrackerSummary, TurnSkillActivation,
};
#[allow(unused_imports)]
pub use suggestion::{Suggestion, SuggestionEngine, SuggestionSummary, SuggestionType};
#[allow(unused_imports)]
pub use suggestion_manager::{
    SuggestionFeedback, SuggestionManager, TrackedSuggestion, TrackedSuggestionSummary,
};
pub use task::{TaskState, TaskSummary};
pub use task_manager::TaskManager;
#[allow(unused_imports)]
pub use tool_pattern_learner::{LearnedPattern, PatternAnalysis, ToolPatternLearner, ToolStats};
#[allow(unused_imports)]
pub use tool_sequence_advisor::{
    RecommendationConfidence, SequenceRecommendation, ToolRecommendation, ToolSequenceAdvisor,
};
#[allow(unused_imports)]
pub use tool_strategy::{ToolGuidance, ToolStrategy, UserIntent, WorkflowPattern};
#[allow(unused_imports)]
pub use turn_feedback::{
    FeedbackRating, GlobalFeedbackStats, TurnFeedback, TurnFeedbackManager, TurnFeedbackSummary,
};
#[allow(unused_imports)]
pub use turn_history::{ToolExecution, TurnHistoryManager, TurnRecord, TurnStats, TurnSummary};
#[allow(unused_imports)]
pub use turn_log::{TurnLog, TurnLogEntry, TurnLogSummary};
#[allow(unused_imports)]
pub use turn_summary::{AgentTurnSummary, ToolExecutionSummary};
