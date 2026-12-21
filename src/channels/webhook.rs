//! Generic Webhook channel — receives messages via HTTP POST and sends replies
//! to a configurable outbound URL. Ported from ZeroClaw's webhook channel.

use super::{Channel, InboundMessage, OutboundMessage};
use async_trait::async_trait;
use axum::{extract::State, routing::post, Router};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WebhookConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alias: String,
    #[serde(default = "default_port")]
    pub listen_port: u16,
    #[serde(default)]
    pub listen_path: Option<String>,
    #[serde(default)]
    pub send_url: Option<String>,
    #[serde(default = "default_method")]
    pub send_method: String,
    #[serde(default)]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
}

fn default_port() -> u16 {
    18789
}
fn default_method() -> String {
    "POST".to_string()
}

#[derive(Debug, Deserialize)]
struct IncomingWebhook {
    sender: String,
    content: String,
    #[serde(default)]
    thread_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct OutgoingWebhook {
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipient: Option<String>,
}

struct WebhookState {
    alias: String,
    secret: Option<String>,
    tx: tokio::sync::mpsc::Sender<InboundMessage>,
    counter: AtomicU64,
}

pub struct WebhookChannel {
    cfg: WebhookConfig,
}

impl WebhookChannel {
    pub fn new(cfg: WebhookConfig) -> Self {
        Self { cfg }
    }
}

#[async_trait]
impl Channel for WebhookChannel {
    fn name(&self) -> &str {
        "webhook"
    }

    fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()> {
        let Some(send_url) = &self.cfg.send_url else {
            return Ok(()); // no outbound URL configured
        };

        let payload = OutgoingWebhook {
            content: msg.content.clone(),
            thread_id: msg.in_reply_to.clone(),
            recipient: if msg.recipient.is_empty() {
                None
            } else {
                Some(msg.recipient.clone())
            },
        };

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        let mut req = client.request(
            self.cfg
                .send_method
                .parse()
                .unwrap_or(reqwest::Method::POST),
            send_url,
        );
        if let Some(auth) = &self.cfg.auth_header {
            req = req.header("Authorization", auth);
        }
        let resp = req.json(&payload).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("webhook send failed: HTTP {}", resp.status());
        }
        Ok(())
    }

    async fn listen(&self, tx: tokio::sync::mpsc::Sender<InboundMessage>) -> anyhow::Result<()> {
        let path = {
            let p = self
                .cfg
                .listen_path
                .clone()
                .unwrap_or_else(|| "/webhook".to_string());
            if p.starts_with('/') {
                p
            } else {
                format!("/{p}")
            }
        };
        let state = Arc::new(WebhookState {
            alias: self.cfg.alias.clone(),
            secret: self.cfg.secret.clone(),
            tx,
            counter: AtomicU64::new(0),
        });
        let app = Router::new()
            .route(&path, post(handle_webhook))
            .with_state(state);
        let addr = format!("0.0.0.0:{}", self.cfg.listen_port);
        tracing::info!(%addr, %path, "webhook channel listening");
        let listener = tokio::net::TcpListener::bind(&addr).await?;
        axum::serve(listener, app).await?;
        Ok(())
    }
}

async fn handle_webhook(
    State(state): State<Arc<WebhookState>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::http::StatusCode {
    use axum::http::StatusCode;

    // HMAC-SHA256 signature verification (x-webhook-signature: sha256=<hex>).
    if let Some(secret) = &state.secret {
        use hmac::{Hmac, Mac};
        type HmacSha256 = Hmac<sha2::Sha256>;
        let sig = headers
            .get("x-webhook-signature")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let sig = sig.strip_prefix("sha256=").unwrap_or(sig);
        let expected = hex::decode(sig).unwrap_or_default();
        let valid = HmacSha256::new_from_slice(secret.as_bytes())
            .ok()
            .and_then(|mut mac| {
                mac.update(&body);
                mac.verify_slice(&expected).ok()
            })
            .is_some();
        if !valid {
            tracing::warn!("webhook: invalid signature, rejecting");
            return StatusCode::UNAUTHORIZED;
        }
    }

    let payload: IncomingWebhook = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "webhook: invalid JSON payload");
            return StatusCode::BAD_REQUEST;
        }
    };
    if payload.content.is_empty() {
        return StatusCode::BAD_REQUEST;
    }

    let seq = state.counter.fetch_add(1, Ordering::Relaxed);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let reply_target = payload
        .thread_id
        .clone()
        .unwrap_or_else(|| payload.sender.clone());
    let alias = if state.alias.is_empty() {
        None
    } else {
        Some(state.alias.clone())
    };

    let msg = InboundMessage {
        id: format!("webhook_{seq}"),
        sender: payload.sender,
        sender_id: None,
        reply_target,
        content: payload.content,
        channel: "webhook".to_string(),
        alias,
        timestamp,
    };

    if state.tx.send(msg).await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    StatusCode::OK
}
