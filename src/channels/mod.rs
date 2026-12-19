//! Channel adapters — bridge external IM platforms into the TinyClaw agent runtime.
//!
//! Design: each channel implements [`Channel`] with two directions:
//!   - `listen(tx)` — receive inbound messages from the platform, push into `tx`
//!   - `send(msg)`  — deliver an outbound reply back to the platform
//!
//! A [`ChannelManager`] owns all enabled channels, spawns their `listen()` loops,
//! and routes inbound messages to the TinyClaw `Agent` (via `agent.turn` semantics),
//! then sends the reply back through the originating channel.
//!
//! This module is intentionally self-contained: no zeroclaw_* dependencies.

pub mod dingtalk;
pub mod lark;
pub mod qq;
pub mod webhook;
pub mod wechat;

use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::mpsc;

/// An inbound message from a channel, normalized to TinyClaw's session model.
#[derive(Debug, Clone)]
pub struct InboundMessage {
    /// Platform message id (used for dedup and reply correlation).
    pub id: String,
    /// Display name / sender handle.
    pub sender: String,
    /// Stable sender id on the platform.
    pub sender_id: Option<String>,
    /// Where the reply should go, in the channel's own addressing.
    pub reply_target: String,
    /// Message text (attachments rendered as markers where supported).
    pub content: String,
    /// Channel identifier, e.g. "qq", "dingtalk", "lark", "wechat", "webhook".
    pub channel: String,
    /// Optional channel alias (multiple bot instances).
    pub alias: Option<String>,
    /// Unix timestamp in seconds.
    pub timestamp: u64,
}

/// An outbound message to a channel.
#[derive(Debug, Clone)]
pub struct OutboundMessage {
    /// Recipient in the channel's addressing (usually `InboundMessage.reply_target`).
    pub recipient: String,
    /// Reply text.
    pub content: String,
    /// Platform message id this replies to (for threaded/passive replies).
    pub in_reply_to: Option<String>,
}

/// Core channel trait — implemented by every IM adapter.
#[async_trait]
pub trait Channel: Send + Sync {
    /// Short channel name, e.g. "qq".
    fn name(&self) -> &str;

    /// Whether this channel is enabled (has valid credentials).
    fn is_enabled(&self) -> bool {
        true
    }

    /// Receive messages from the platform and push them into `tx`.
    /// Runs until the channel is shut down or an unrecoverable error occurs.
    async fn listen(&self, tx: mpsc::Sender<InboundMessage>) -> anyhow::Result<()>;

    /// Send one message through the platform.
    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()>;
}

/// Build a TinyClaw session key from a channel message.
///
/// Format: `channel:<name>[/<alias>]:<reply_target>` so each IM conversation
/// gets an isolated session with stable history.
pub fn session_key_for(msg: &InboundMessage) -> String {
    let base = match &msg.alias {
        Some(a) if !a.is_empty() => format!("{}.{}", msg.channel, a),
        _ => msg.channel.clone(),
    };
    format!("{}:{}", base, msg.reply_target)
}

/// Shared channel configuration (deserialized from `channels` in config).
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct ChannelsConfig {
    #[serde(default)]
    pub webhook: Vec<webhook::WebhookConfig>,
    #[serde(default)]
    pub dingtalk: Vec<dingtalk::DingTalkConfig>,
    #[serde(default)]
    pub qq: Vec<qq::QQConfig>,
    #[serde(default)]
    pub lark: Vec<lark::LarkConfig>,
    #[serde(default)]
    pub wechat: Vec<wechat::WeChatConfig>,
}

/// A handle to a running channel instance.
pub struct ChannelHandle {
    pub name: String,
    pub alias: String,
    pub channel: Arc<dyn Channel>,
}

/// Spawn all enabled channel listeners; inbound messages are routed to `in_tx`.
/// Returns the list of running handles (kept alive by the caller).
pub async fn spawn_channels(
    cfg: &ChannelsConfig,
    in_tx: mpsc::Sender<InboundMessage>,
) -> anyhow::Result<Vec<ChannelHandle>> {
    let mut handles = Vec::new();

    for c in &cfg.webhook {
        if !c.enabled {
            continue;
        }
        let ch = Arc::new(webhook::WebhookChannel::new(c.clone()));
        spawn_one(&mut handles, "webhook", &c.alias, ch.clone(), in_tx.clone());
    }
    for c in &cfg.dingtalk {
        if !c.enabled {
            continue;
        }
        let ch = Arc::new(dingtalk::DingTalkChannel::new(c.clone()));
        spawn_one(
            &mut handles,
            "dingtalk",
            &c.alias,
            ch.clone(),
            in_tx.clone(),
        );
    }
    for c in &cfg.qq {
        if !c.enabled {
            continue;
        }
        let ch = Arc::new(qq::QQChannel::new(c.clone()));
        spawn_one(&mut handles, "qq", &c.alias, ch.clone(), in_tx.clone());
    }
    for c in &cfg.lark {
        if !c.enabled {
            continue;
        }
        let ch = Arc::new(lark::LarkChannel::new(c.clone()));
        spawn_one(&mut handles, "lark", &c.alias, ch.clone(), in_tx.clone());
    }
    for c in &cfg.wechat {
        if !c.enabled {
            continue;
        }
        let ch = Arc::new(wechat::WeChatChannel::new(c.clone()));
        spawn_one(&mut handles, "wechat", &c.alias, ch.clone(), in_tx.clone());
    }

    Ok(handles)
}

fn spawn_one(
    handles: &mut Vec<ChannelHandle>,
    name: &str,
    alias: &str,
    ch: Arc<dyn Channel>,
    tx: mpsc::Sender<InboundMessage>,
) {
    let ch_clone = ch.clone();
    let ch_name = name.to_string();
    tokio::spawn(async move {
        match ch_clone.listen(tx).await {
            Ok(()) => tracing::info!(channel = %ch_name, "channel listener stopped"),
            Err(e) => tracing::error!(channel = %ch_name, error = %e, "channel listener failed"),
        }
    });
    handles.push(ChannelHandle {
        name: name.to_string(),
        alias: alias.to_string(),
        channel: ch,
    });
}

/// Route inbound channel messages to the agent and send replies back.
///
/// This loop is spawned by `main`; it calls `Agent::send_message` for each
/// inbound message (equivalent to the JSON-RPC `agent.turn` path) and delivers
/// the reply via the channel that received the message.
pub async fn run_dispatch_loop(
    mut rx: mpsc::Receiver<InboundMessage>,
    handles: Arc<Vec<ChannelHandle>>,
    agent: Arc<crate::agent::Agent>,
) {
    while let Some(msg) = rx.recv().await {
        let session_key = session_key_for(&msg);
        let text = msg.content.clone();
        let ch_name = msg.channel.clone();
        let alias = msg.alias.clone().unwrap_or_default();

        tracing::info!(channel = %ch_name, session = %session_key, "channel message -> agent");

        let agent = agent.clone();
        let reply =
            tokio::spawn(async move { agent.send_message(&session_key, &text, None).await }).await;

        let content = match reply {
            Ok(Ok(text)) => text,
            Ok(Err(e)) => {
                tracing::error!(channel = %ch_name, error = %e, "agent turn failed");
                format!("⚠️ Agent error: {}", e)
            }
            Err(e) => {
                tracing::error!(channel = %ch_name, error = %e, "agent task panicked");
                "⚠️ Internal error".to_string()
            }
        };

        // Find the originating channel handle and send the reply.
        let target = handles
            .iter()
            .find(|h| h.name == ch_name && h.alias == alias);
        if let Some(handle) = target {
            let out = OutboundMessage {
                recipient: msg.reply_target.clone(),
                content,
                in_reply_to: Some(msg.id.clone()),
            };
            if let Err(e) = handle.channel.send(&out).await {
                tracing::error!(channel = %ch_name, error = %e, "failed to send channel reply");
            }
        } else {
            tracing::warn!(channel = %ch_name, alias = %alias, "no channel handle for reply");
        }
    }
}
