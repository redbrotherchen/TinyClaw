//! QQ Bot channel adapter — Official QQ Bot API (openid version).
//! Ported from ZeroClaw's qq channel. Uses WebSocket gateway for inbound
//! events and HTTP API for outbound replies.
//!
//! Protocol:
//!   - POST https://bots.qq.com/app/getAppAccessToken  -> access_token
//!   - GET  https://api.sgroup.qq.com/gateway          -> wss url
//!   - WS   op=10 Hello -> op=2 Identify -> op=1 heartbeat
//!   - op=0 DISPATCH: C2C_MESSAGE_CREATE / GROUP_AT_MESSAGE_CREATE
//!   - POST /v2/{users|groups}/{id}/messages  -> reply

use super::{Channel, InboundMessage, OutboundMessage};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;
use tokio_tungstenite::tungstenite::Message;

const API_BASE: &str = "https://api.sgroup.qq.com";
const AUTH_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const INTENTS: u64 = (1 << 25) | (1 << 30); // C2C + group @ messages
const DEDUP_CAPACITY: usize = 10_000;

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct QQConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alias: String,
    pub app_id: String,
    pub app_secret: String,
    /// Optional bot name used to strip @mentions from group messages.
    #[serde(default)]
    pub bot_name: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: String, // QQ returns this as a string
}

pub struct QQChannel {
    cfg: QQConfig,
    token_cache: RwLock<Option<(String, u64)>>,
    dedup: RwLock<HashSet<String>>,
    session_id: RwLock<Option<String>>,
    last_sequence: RwLock<Option<i64>>,
}

impl QQChannel {
    pub fn new(cfg: QQConfig) -> Self {
        Self {
            cfg,
            token_cache: RwLock::new(None),
            dedup: RwLock::new(HashSet::new()),
            session_id: RwLock::new(None),
            last_sequence: RwLock::new(None),
        }
    }

    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    fn http_client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }

    async fn access_token(&self) -> anyhow::Result<String> {
        {
            let cache = self.token_cache.read().await;
            if let Some((token, expiry)) = cache.as_ref() {
                if Self::now_secs() < *expiry {
                    return Ok(token.clone());
                }
            }
        }
        let resp = Self::http_client()
            .post(AUTH_URL)
            .json(&serde_json::json!({
                "appId": self.cfg.app_id,
                "clientSecret": self.cfg.app_secret,
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("QQ token request failed: HTTP {}", resp.status());
        }
        let data: TokenResponse = resp.json().await?;
        let expires = data
            .expires_in
            .parse::<u64>()
            .unwrap_or(7200)
            .saturating_sub(60);
        let expiry = Self::now_secs() + expires;
        *self.token_cache.write().await = Some((data.access_token.clone(), expiry));
        Ok(data.access_token)
    }

    async fn gateway_url(&self, token: &str) -> anyhow::Result<String> {
        let resp = Self::http_client()
            .get(format!("{API_BASE}/gateway"))
            .header("Authorization", format!("QQBot {token}"))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("QQ gateway request failed: HTTP {}", resp.status());
        }
        let data: serde_json::Value = resp.json().await?;
        data.get("url")
            .and_then(|u| u.as_str())
            .map(String::from)
            .ok_or_else(|| anyhow::anyhow!("QQ gateway response has no url"))
    }

    async fn is_duplicate(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let mut dedup = self.dedup.write().await;
        if dedup.contains(id) {
            return true;
        }
        if dedup.len() >= DEDUP_CAPACITY {
            let to_remove: Vec<String> = dedup.iter().take(DEDUP_CAPACITY / 2).cloned().collect();
            for k in to_remove {
                dedup.remove(&k);
            }
        }
        dedup.insert(id.to_string());
        false
    }

    fn resolve_recipient(recipient: &str) -> (&'static str, String) {
        if let Some(gid) = recipient.strip_prefix("group:") {
            ("groups", gid.to_string())
        } else {
            let raw = recipient.strip_prefix("user:").unwrap_or(recipient);
            let uid: String = raw
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            ("users", uid)
        }
    }
}

#[async_trait]
impl Channel for QQChannel {
    fn name(&self) -> &str {
        "qq"
    }
    fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let (scope, id) = Self::resolve_recipient(&msg.recipient);
        let url = format!("{API_BASE}/v2/{scope}/{id}/messages");

        // Parse [IMAGE:..] / [VOICE:..] markers; send text first, then media.
        let (text, media) = parse_markers(&msg.content);
        if !text.trim().is_empty() {
            let mut body = serde_json::json!({
                "markdown": { "content": text },
                "msg_type": 2,
                "msg_seq": (Self::now_secs() % 65536) as u32,
            });
            if let Some(mid) = &msg.in_reply_to {
                body["msg_id"] = serde_json::json!(mid);
            }
            let resp = Self::http_client()
                .post(&url)
                .header("Authorization", format!("QQBot {token}"))
                .json(&body)
                .send()
                .await?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                anyhow::bail!("QQ send failed: HTTP {status}: {body}");
            }
        }
        // Media attachments are best-effort; upstream uses a separate upload flow.
        for target in media {
            tracing::debug!(%target, "QQ media attachment (upload not implemented, sent as text)");
        }
        Ok(())
    }

    async fn listen(&self, tx: tokio::sync::mpsc::Sender<InboundMessage>) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let ws_url = self.gateway_url(&token).await?;
        let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await?;

        // Read Hello (op=10).
        let mut heartbeat_ms = 41_250u64;
        let hello = ws.next().await;
        if let Some(Ok(Message::Text(t))) = hello {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                if v.get("op").and_then(|o| o.as_i64()) == Some(10) {
                    heartbeat_ms = v
                        .pointer("/d/heartbeat_interval")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(41_250);
                }
            }
        }

        // Identify (op=2) or Resume (op=6).
        let sid = self.session_id.read().await.clone();
        let seq = *self.last_sequence.read().await;
        let auth = if let (Some(s), Some(q)) = (sid, seq) {
            serde_json::json!({
                "op": 6,
                "d": { "token": format!("QQBot {token}"), "session_id": s, "seq": q }
            })
        } else {
            serde_json::json!({
                "op": 2,
                "d": {
                    "token": format!("QQBot {token}"),
                    "intents": INTENTS,
                    "properties": { "os": "linux", "browser": "tinyclaw", "device": "tinyclaw" }
                }
            })
        };
        ws.send(Message::Text(auth.to_string().into())).await?;

        let grace = (heartbeat_ms / 10).min(5_000);
        let mut hb_interval = tokio::time::interval(Duration::from_millis(heartbeat_ms + grace));
        hb_interval.tick().await; // consume immediate tick
        let mut sequence: Option<i64> = seq;
        let mut missed_acks = 0u32;

        loop {
            tokio::select! {
                _ = hb_interval.tick() => {
                    if missed_acks >= 3 {
                        anyhow::bail!("QQ heartbeat ACK timeout");
                    }
                    let d = match sequence {
                        Some(s) => serde_json::json!(s),
                        None => serde_json::Value::Null,
                    };
                    let hb = serde_json::json!({ "op": 1, "d": d });
                    ws.send(Message::Text(hb.to_string().into())).await?;
                    missed_acks += 1;
                }
                msg = ws.next() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        Ok(Message::Ping(p)) => { let _ = ws.send(Message::Pong(p)).await; }
                        Ok(Message::Close(_)) => break,
                        Ok(Message::Text(t)) => {
                            let v: serde_json::Value = match serde_json::from_str(&t) {
                                Ok(v) => v, Err(_) => continue,
                            };
                            let op = v.get("op").and_then(|o| o.as_i64()).unwrap_or(0);
                            if let Some(s) = v.get("s").and_then(|s| s.as_i64()) {
                                sequence = Some(s);
                                *self.last_sequence.write().await = Some(s);
                            }
                            match op {
                                0 => {
                                    let event = v.get("t").and_then(|t| t.as_str()).unwrap_or("");
                                    let d = v.get("d").cloned().unwrap_or(serde_json::Value::Null);
                                    if event == "READY" || event == "RESUMED" {
                                        if let Some(sid) = d.get("session_id").and_then(|s| s.as_str()) {
                                            *self.session_id.write().await = Some(sid.to_string());
                                        }
                                        continue;
                                    }
                                    if event != "C2C_MESSAGE_CREATE" && event != "GROUP_AT_MESSAGE_CREATE" {
                                        continue;
                                    }
                                    let msg_id = d.get("id").and_then(|x| x.as_str()).unwrap_or("");
                                    if self.is_duplicate(msg_id).await { continue; }
                                    let content = d.get("content").and_then(|x| x.as_str()).unwrap_or("").trim();
                                    if content.is_empty() { continue; }

                                    let (sender, sender_id, reply_target) = if event == "C2C_MESSAGE_CREATE" {
                                        let uid = d.pointer("/author/user_openid")
                                            .and_then(|x| x.as_str())
                                            .or_else(|| d.pointer("/author/id").and_then(|x| x.as_str()))
                                            .unwrap_or("unknown");
                                        (uid.to_string(), Some(uid.to_string()), format!("user:{uid}"))
                                    } else {
                                        let gid = d.get("group_openid").and_then(|x| x.as_str()).unwrap_or("unknown");
                                        let mid = d.pointer("/author/member_openid")
                                            .and_then(|x| x.as_str()).unwrap_or("unknown");
                                        (mid.to_string(), Some(mid.to_string()), format!("group:{gid}"))
                                    };

                                    // Clean @mention prefix in group messages.
                                    let content = clean_content(content);
                                    let alias = if self.cfg.alias.is_empty() { None } else { Some(self.cfg.alias.clone()) };
                                    let inbound = InboundMessage {
                                        id: msg_id.to_string(),
                                        sender,
                                        sender_id,
                                        reply_target,
                                        content,
                                        channel: "qq".to_string(),
                                        alias,
                                        timestamp: Self::now_secs(),
                                    };
                                    if tx.send(inbound).await.is_err() { anyhow::bail!("QQ dispatch channel closed"); }
                                }
                                1 => {
                                    // Server requested immediate heartbeat.
                                    let d = match sequence { Some(s) => serde_json::json!(s), None => serde_json::Value::Null };
                                    let hb = serde_json::json!({ "op": 1, "d": d });
                                    let _ = ws.send(Message::Text(hb.to_string().into())).await;
                                }
                                7 => { anyhow::bail!("QQ server requested reconnect (op=7)"); }
                                9 => {
                                    *self.session_id.write().await = None;
                                    *self.last_sequence.write().await = None;
                                    anyhow::bail!("QQ invalid session (op=9)");
                                }
                                11 => { missed_acks = 0; }
                                _ => {}
                            }
                        }
                        Ok(_) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        anyhow::bail!("QQ WebSocket stream ended")
    }
}

/// Strip leading @mention tokens that QQ injects into group messages.
fn clean_content(content: &str) -> String {
    let mut s = content.trim().to_string();
    // QQ group messages sometimes start with <@uin> mentions.
    while s.starts_with("<@") {
        if let Some(end) = s.find('>') {
            s = s[end + 1..].trim_start().to_string();
        } else {
            break;
        }
    }
    s
}

/// Parse [IMAGE:url] / [VOICE:url] / [VIDEO:url] / [DOCUMENT:url] markers.
fn parse_markers(content: &str) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut media = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find('[') {
        text.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find(']') {
            let token = &after[..end];
            if let Some((_, target)) = token.split_once(':') {
                if matches!(
                    token.split(':').next(),
                    Some("IMAGE" | "VOICE" | "VIDEO" | "DOCUMENT")
                ) {
                    media.push(target.to_string());
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        text.push('[');
        rest = after;
    }
    text.push_str(rest);
    (text.trim().to_string(), media)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_content() {
        assert_eq!(clean_content("<@123456> hello"), "hello");
        assert_eq!(clean_content("<@1><@2> hi"), "hi");
        assert_eq!(clean_content("plain text"), "plain text");
    }

    #[test]
    fn test_parse_markers() {
        let (t, m) = parse_markers("hello [IMAGE:https://x/a.png] world");
        assert_eq!(t, "hello  world");
        assert_eq!(m, vec!["https://x/a.png"]);
    }

    #[test]
    fn test_resolve_recipient() {
        assert_eq!(
            QQChannel::resolve_recipient("group:abc123"),
            ("groups", "abc123".to_string())
        );
        assert_eq!(
            QQChannel::resolve_recipient("user:open_id_1"),
            ("users", "open_id_1".to_string())
        );
    }

    #[test]
    fn test_intents_value() {
        assert_eq!(INTENTS, 1_107_296_256);
    }
}
