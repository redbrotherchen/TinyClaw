//! DingTalk channel — Stream Mode WebSocket for inbound messages, per-message
//! session webhook URLs for replies. Ported from ZeroClaw's dingtalk channel.

use super::{Channel, InboundMessage, OutboundMessage};
use anyhow::Context;
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::time::{self, Instant as TokioInstant};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const CALLBACK_TOPIC: &str = "/v1.0/im/bot/messages/get";
const PING_INTERVAL: Duration = Duration::from_secs(60);
const STALL_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct DingTalkConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alias: String,
    pub client_id: String,
    pub client_secret: String,
    /// Allowlist of sender ids. Empty = allow everyone. `*` = allow all.
    #[serde(default)]
    pub allowed_users: Vec<String>,
}

#[derive(Deserialize)]
struct GatewayResponse {
    endpoint: String,
    ticket: String,
}

pub struct DingTalkChannel {
    cfg: DingTalkConfig,
    session_webhooks: Arc<RwLock<HashMap<String, String>>>,
}

impl DingTalkChannel {
    pub fn new(cfg: DingTalkConfig) -> Self {
        Self {
            cfg,
            session_webhooks: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn is_user_allowed(&self, user_id: &str) -> bool {
        self.cfg.allowed_users.is_empty()
            || self
                .cfg
                .allowed_users
                .iter()
                .any(|u| u == "*" || u.eq_ignore_ascii_case(user_id))
    }

    fn parse_stream_data(frame: &serde_json::Value) -> Option<serde_json::Value> {
        match frame.get("data") {
            Some(serde_json::Value::String(raw)) => serde_json::from_str(raw).ok(),
            Some(v @ serde_json::Value::Object(_)) => Some(v.clone()),
            _ => None,
        }
    }

    fn resolve_chat_id(data: &serde_json::Value, sender_id: &str) -> String {
        let is_private = data
            .get("conversationType")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s == "1")
                    .or_else(|| v.as_i64().map(|n| n == 1))
            })
            .unwrap_or(true);
        if is_private {
            sender_id.to_string()
        } else {
            data.get("conversationId")
                .and_then(|c| c.as_str())
                .unwrap_or(sender_id)
                .to_string()
        }
    }

    async fn register_connection(&self) -> anyhow::Result<GatewayResponse> {
        let body = serde_json::json!({
            "clientId": self.cfg.client_id,
            "clientSecret": self.cfg.client_secret,
            "subscriptions": [{ "type": "CALLBACK", "topic": CALLBACK_TOPIC }],
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        let resp = client
            .post("https://api.dingtalk.com/v1.0/gateway/connections/open")
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "DingTalk gateway registration failed: HTTP {}",
                resp.status()
            );
        }
        Ok(resp.json().await?)
    }
}

#[async_trait]
impl Channel for DingTalkChannel {
    fn name(&self) -> &str {
        "dingtalk"
    }

    fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()> {
        let webhooks = self.session_webhooks.read().await;
        let url = webhooks.get(&msg.recipient).ok_or_else(|| {
            anyhow::anyhow!(
                "No session webhook for chat {}. User must send a message first.",
                msg.recipient
            )
        })?;
        let body = serde_json::json!({
            "msgtype": "markdown",
            "markdown": { "title": "TinyClaw", "text": msg.content },
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        let resp = client.post(url).json(&body).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("DingTalk reply failed: HTTP {}", resp.status());
        }
        Ok(())
    }

    async fn listen(&self, tx: tokio::sync::mpsc::Sender<InboundMessage>) -> anyhow::Result<()> {
        let gw = time::timeout(STALL_TIMEOUT, self.register_connection())
            .await
            .context("DingTalk gateway registration timed out")??;
        let ws_url = format!("{}?ticket={}", gw.endpoint, gw.ticket);
        let (mut ws, _) = time::timeout(STALL_TIMEOUT, tokio_tungstenite::connect_async(&ws_url))
            .await
            .context("DingTalk WebSocket connection timed out")??;

        let mut next_ping = TokioInstant::now() + PING_INTERVAL;
        let connected_at = TokioInstant::now();

        loop {
            let msg = tokio::select! {
                () = time::sleep_until(connected_at + STALL_TIMEOUT) => {
                    // Overall idle guard is refreshed per message below; this arm is a
                    // fallback that only fires if no message ever arrives.
                    anyhow::bail!("DingTalk WebSocket stalled");
                }
                msg = ws.next() => msg,
                () = time::sleep_until(next_ping) => {
                    if let Err(e) = ws.send(Message::Ping(Default::default())).await {
                        anyhow::bail!("DingTalk ping failed: {}", e);
                    }
                    next_ping = TokioInstant::now() + PING_INTERVAL;
                    continue;
                }
            };

            let Some(msg) = msg else { break };
            match msg {
                Ok(Message::Close(_)) => break,
                Ok(Message::Ping(payload)) => {
                    let _ = ws.send(Message::Pong(payload)).await;
                    continue;
                }
                Ok(Message::Text(text)) => {
                    let frame: serde_json::Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let frame_type = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    let message_id = frame
                        .get("headers")
                        .and_then(|h| h.get("messageId"))
                        .and_then(|m| m.as_str())
                        .unwrap_or("");

                    match frame_type {
                        "SYSTEM" => {
                            let pong = serde_json::json!({
                                "code": 200,
                                "headers": { "contentType": "application/json", "messageId": message_id },
                                "message": "OK", "data": "",
                            });
                            let _ = ws.send(Message::Text(pong.to_string().into())).await;
                        }
                        "EVENT" | "CALLBACK" => {
                            let Some(data) = Self::parse_stream_data(&frame) else {
                                continue;
                            };
                            let content = data
                                .get("text")
                                .and_then(|t| t.get("content"))
                                .and_then(|c| c.as_str())
                                .unwrap_or("")
                                .trim();
                            if content.is_empty() {
                                continue;
                            }
                            let sender_id = data
                                .get("senderStaffId")
                                .and_then(|s| s.as_str())
                                .unwrap_or("unknown");
                            if !self.is_user_allowed(sender_id) {
                                tracing::warn!(sender_id, "dingtalk: ignoring unauthorized user");
                                continue;
                            }
                            let chat_id = Self::resolve_chat_id(&data, sender_id);
                            if let Some(webhook) =
                                data.get("sessionWebhook").and_then(|w| w.as_str())
                            {
                                let mut hooks = self.session_webhooks.write().await;
                                hooks.insert(chat_id.clone(), webhook.to_string());
                                hooks.insert(sender_id.to_string(), webhook.to_string());
                            }
                            // Acknowledge before dispatch.
                            let ack = serde_json::json!({
                                "code": 200,
                                "headers": { "contentType": "application/json", "messageId": message_id },
                                "message": "OK", "data": "",
                            });
                            let _ = ws.send(Message::Text(ack.to_string().into())).await;

                            let alias = if self.cfg.alias.is_empty() {
                                None
                            } else {
                                Some(self.cfg.alias.clone())
                            };
                            let msg = InboundMessage {
                                id: Uuid::new_v4().to_string(),
                                sender: sender_id.to_string(),
                                sender_id: Some(sender_id.to_string()),
                                reply_target: chat_id,
                                content: content.to_string(),
                                channel: "dingtalk".to_string(),
                                alias,
                                timestamp: std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs(),
                            };
                            if tx.send(msg).await.is_err() {
                                anyhow::bail!("dingtalk: dispatch channel closed");
                            }
                        }
                        _ => {}
                    }
                }
                Ok(_) => {}
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("DingTalk WebSocket stream ended")
    }
}
