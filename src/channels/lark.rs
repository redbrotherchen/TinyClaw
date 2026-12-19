//! Feishu/Lark channel adapter — long-connection (WebSocket) mode.
//! Ported from ZeroClaw's lark channel. Uses the protobuf `pbbp2` frame
//! protocol (NOT JSON subscribe), with hand-rolled varint encoding.

use super::{Channel, InboundMessage, OutboundMessage};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tokio_tungstenite::tungstenite::Message as WsMsg;

const FEISHU_API: &str = "https://open.feishu.cn/open-apis";
const FEISHU_WS_BASE: &str = "https://open.feishu.cn";
const LARK_API: &str = "https://open.larksuite.com/open-apis";
const LARK_WS_BASE: &str = "https://open.larksuite.com";
const WS_WATCHDOG: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct LarkConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alias: String,
    pub app_id: String,
    pub app_secret: String,
    /// Use Lark (international) instead of Feishu.
    #[serde(default)]
    pub lark: bool,
    /// Only respond in group chats when the bot is @mentioned.
    #[serde(default)]
    pub mention_only: bool,
    /// Allowlist of sender open_ids. Empty = allow all.
    #[serde(default)]
    pub allowed_users: Vec<String>,
}

// ── Minimal protobuf frame (pbbp2) ─────────────────────────────────

#[derive(Debug, Clone, Default)]
struct PbHeader {
    key: String,
    value: String,
}

#[derive(Debug, Clone, Default)]
struct PbFrame {
    seq_id: u64,
    log_id: u64,
    service: i32,
    method: i32, // 0=CONTROL, 1=DATA
    headers: Vec<PbHeader>,
    payload: Option<Vec<u8>>,
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_key(out: &mut Vec<u8>, field: u8, wire: u8) {
    put_varint(out, ((field as u64) << 3) | wire as u64);
}

fn put_bytes(out: &mut Vec<u8>, field: u8, data: &[u8]) {
    put_key(out, field, 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn put_u64(out: &mut Vec<u8>, field: u8, value: u64) {
    put_key(out, field, 0);
    put_varint(out, value);
}

impl PbFrame {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.seq_id != 0 {
            put_u64(&mut out, 1, self.seq_id);
        }
        if self.log_id != 0 {
            put_u64(&mut out, 2, self.log_id);
        }
        if self.service != 0 {
            put_u64(&mut out, 3, self.service as u64);
        }
        if self.method != 0 {
            put_u64(&mut out, 4, self.method as u64);
        }
        for h in &self.headers {
            let mut hb = Vec::new();
            put_bytes(&mut hb, 1, h.key.as_bytes());
            put_bytes(&mut hb, 2, h.value.as_bytes());
            put_bytes(&mut out, 5, &hb);
        }
        if let Some(p) = &self.payload {
            put_bytes(&mut out, 8, p);
        }
        out
    }

    fn get_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        let mut shift = 0;
        while *pos < data.len() && shift < 64 {
            let b = data[*pos];
            *pos += 1;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Some(v);
            }
            shift += 7;
        }
        None
    }

    fn decode(data: &[u8]) -> Option<Self> {
        let mut frame = PbFrame::default();
        let mut pos = 0usize;
        while pos < data.len() {
            let key = Self::get_varint(data, &mut pos)?;
            let field = (key >> 3) as u8;
            let wire = (key & 0x07) as u8;
            match wire {
                0 => {
                    let v = Self::get_varint(data, &mut pos)?;
                    match field {
                        1 => frame.seq_id = v,
                        2 => frame.log_id = v,
                        3 => frame.service = v as i32,
                        4 => frame.method = v as i32,
                        _ => {}
                    }
                }
                2 => {
                    let len = Self::get_varint(data, &mut pos)? as usize;
                    if pos + len > data.len() {
                        return None;
                    }
                    let slice = &data[pos..pos + len];
                    pos += len;
                    match field {
                        5 => {
                            let mut hp = 0usize;
                            let mut h = PbHeader::default();
                            while hp < slice.len() {
                                let hk = Self::get_varint(slice, &mut hp)?;
                                let hf = (hk >> 3) as u8;
                                let hw = (hk & 0x07) as u8;
                                if hw != 2 {
                                    return None;
                                }
                                let hl = Self::get_varint(slice, &mut hp)? as usize;
                                if hp + hl > slice.len() {
                                    return None;
                                }
                                let val = String::from_utf8_lossy(&slice[hp..hp + hl]).to_string();
                                hp += hl;
                                match hf {
                                    1 => h.key = val,
                                    2 => h.value = val,
                                    _ => {}
                                }
                            }
                            frame.headers.push(h);
                        }
                        8 => frame.payload = Some(slice.to_vec()),
                        _ => {}
                    }
                }
                _ => return None,
            }
        }
        Some(frame)
    }

    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }
}

pub struct LarkChannel {
    cfg: LarkConfig,
    token_cache: Arc<RwLock<Option<(String, Instant)>>>,
    seen: Arc<RwLock<HashMap<String, Instant>>>,
}

impl LarkChannel {
    pub fn new(cfg: LarkConfig) -> Self {
        Self {
            cfg,
            token_cache: Arc::new(RwLock::new(None)),
            seen: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn api_base(&self) -> &str {
        if self.cfg.lark {
            LARK_API
        } else {
            FEISHU_API
        }
    }
    fn ws_base(&self) -> &str {
        if self.cfg.lark {
            LARK_WS_BASE
        } else {
            FEISHU_WS_BASE
        }
    }
    fn locale(&self) -> &str {
        if self.cfg.lark {
            "en"
        } else {
            "zh"
        }
    }

    async fn token(&self) -> anyhow::Result<String> {
        {
            let cache = self.token_cache.read().await;
            if let Some((t, exp)) = cache.as_ref() {
                if Instant::now() < *exp {
                    return Ok(t.clone());
                }
            }
        }
        let resp = reqwest::Client::new()
            .post(format!(
                "{}/auth/v3/tenant_access_token/internal",
                self.api_base()
            ))
            .json(&serde_json::json!({
                "app_id": self.cfg.app_id,
                "app_secret": self.cfg.app_secret,
            }))
            .send()
            .await?;
        let body: serde_json::Value = resp.json().await?;
        if body.get("code").and_then(|c| c.as_i64()) != Some(0) {
            anyhow::bail!(
                "Lark token error: {}",
                body.get("msg")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown")
            );
        }
        let t = body
            .get("tenant_access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("no tenant_access_token"))?;
        let ttl = body
            .get("expire")
            .and_then(|v| v.as_u64())
            .unwrap_or(7200)
            .saturating_sub(120)
            .max(1);
        *self.token_cache.write().await =
            Some((t.to_string(), Instant::now() + Duration::from_secs(ttl)));
        Ok(t.to_string())
    }

    async fn ws_endpoint(&self) -> anyhow::Result<(String, i32, u64)> {
        let resp = reqwest::Client::new()
            .post(format!("{}/callback/ws/endpoint", self.ws_base()))
            .header("locale", self.locale())
            .json(&serde_json::json!({
                "AppID": self.cfg.app_id,
                "AppSecret": self.cfg.app_secret,
            }))
            .send()
            .await?;
        let body: serde_json::Value = resp.json().await?;
        if body.get("code").and_then(|c| c.as_i64()) != Some(0) {
            anyhow::bail!("Lark ws endpoint error: {}", body);
        }
        let data = body
            .get("data")
            .ok_or_else(|| anyhow::anyhow!("no ws data"))?;
        let url = data
            .get("URL")
            .and_then(|u| u.as_str())
            .ok_or_else(|| anyhow::anyhow!("no URL"))?;
        let service_id = url
            .split('?')
            .nth(1)
            .and_then(|q| q.split('&').find(|p| p.starts_with("service_id=")))
            .and_then(|p| p.trim_start_matches("service_id=").parse::<i32>().ok())
            .unwrap_or(0);
        let ping = data
            .pointer("/ClientConfig/PingInterval")
            .and_then(|v| v.as_u64())
            .unwrap_or(120)
            .max(10);
        Ok((url.to_string(), service_id, ping))
    }

    async fn seen(&self, id: &str) -> bool {
        let mut s = self.seen.write().await;
        let now = Instant::now();
        s.retain(|_, t| now.duration_since(*t) < Duration::from_secs(1800));
        if s.contains_key(id) {
            return true;
        }
        s.insert(id.to_string(), now);
        false
    }

    fn is_allowed(&self, sender: &str) -> bool {
        self.cfg.allowed_users.is_empty()
            || self
                .cfg
                .allowed_users
                .iter()
                .any(|u| u == "*" || u == sender)
    }

    async fn send_text(&self, receive_id: &str, text: &str) -> anyhow::Result<()> {
        let token = self.token().await?;
        let id_type = if receive_id.starts_with("ou_") {
            "open_id"
        } else if receive_id.starts_with("on_") {
            "union_id"
        } else if receive_id.starts_with("oc_") {
            "chat_id"
        } else if receive_id.contains('@') {
            "email"
        } else {
            "chat_id"
        };
        // Card 2.0 with markdown block (matches upstream).
        let card = serde_json::json!({
            "schema": "2.0",
            "body": { "elements": [{ "tag": "markdown", "content": text }] }
        });
        let body = serde_json::json!({
            "receive_id": receive_id,
            "msg_type": "interactive",
            "content": card.to_string(),
        });
        let resp = reqwest::Client::new()
            .post(format!(
                "{}/im/v1/messages?receive_id_type={}",
                self.api_base(),
                id_type
            ))
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await?;
        let result: serde_json::Value = resp.json().await?;
        if result.get("code").and_then(|c| c.as_i64()) != Some(0) {
            anyhow::bail!("Lark send error: {}", result);
        }
        Ok(())
    }
}

#[async_trait]
impl Channel for LarkChannel {
    fn name(&self) -> &str {
        "lark"
    }
    fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()> {
        self.send_text(&msg.recipient, &msg.content).await
    }

    async fn listen(&self, tx: tokio::sync::mpsc::Sender<InboundMessage>) -> anyhow::Result<()> {
        let (url, service_id, ping_secs) = self.ws_endpoint().await?;
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await?;

        // First frame: protobuf control ping.
        let mut seq = 0u64;
        seq = seq.wrapping_add(1);
        let ping_frame = PbFrame {
            seq_id: seq,
            service: service_id,
            method: 0,
            headers: vec![PbHeader {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        };
        ws.send(WsMsg::Binary(ping_frame.encode().into())).await?;

        let mut ping_interval = tokio::time::interval(Duration::from_secs(ping_secs));
        ping_interval.tick().await;
        let mut last_recv = Instant::now();
        let mut watchdog = tokio::time::interval(Duration::from_secs(10));

        loop {
            tokio::select! {
                _ = ping_interval.tick() => {
                    seq = seq.wrapping_add(1);
                    let pf = PbFrame {
                        seq_id: seq, service: service_id, method: 0,
                        headers: vec![PbHeader { key: "type".into(), value: "ping".into() }],
                        ..Default::default()
                    };
                    ws.send(WsMsg::Binary(pf.encode().into())).await?;
                }
                _ = watchdog.tick() => {
                    if last_recv.elapsed() > WS_WATCHDOG {
                        anyhow::bail!("Lark WebSocket stalled (no frames for 300s)");
                    }
                }
                msg = ws.next() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        Ok(WsMsg::Ping(p)) => { let _ = ws.send(WsMsg::Pong(p)).await; last_recv = Instant::now(); }
                        Ok(WsMsg::Close(_)) => break,
                        Ok(WsMsg::Binary(b)) => {
                            last_recv = Instant::now();
                            let Some(frame) = PbFrame::decode(&b) else { continue };
                            if frame.method == 0 {
                                // pong / control — optionally update interval
                                if frame.header("type") == Some("pong") {
                                    if let Some(payload) = &frame.payload {
                                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) {
                                            if let Some(n) = v.get("PingInterval").and_then(|n| n.as_u64()).map(|n| n.max(10)) {
                                                ping_interval = tokio::time::interval(Duration::from_secs(n));
                                                ping_interval.tick().await;
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
                            if frame.method != 1 { continue; }
                            // ACK within 3s (clone frame, replace payload, append biz_rt).
                            let mut ack = frame.clone();
                            ack.payload = Some(br#"{"code":200,"headers":{},"data":[]}"#.to_vec());
                            ack.headers.push(PbHeader { key: "biz_rt".into(), value: "0".into() });
                            let _ = ws.send(WsMsg::Binary(ack.encode().into())).await;

                            let Some(payload) = &frame.payload else { continue };
                            let event: serde_json::Value = match serde_json::from_slice(payload) {
                                Ok(v) => v, Err(_) => continue,
                            };
                            let event_type = event.pointer("/header/event_type").and_then(|v| v.as_str()).unwrap_or("");
                            if event_type != "im.message.receive_v1" { continue; }
                            let sender = event.pointer("/event/sender/sender_id/open_id").and_then(|v| v.as_str()).unwrap_or("");
                            let sender_type = event.pointer("/event/sender/sender_type").and_then(|v| v.as_str()).unwrap_or("");
                            if sender_type == "app" || sender_type == "bot" { continue; }
                            if !self.is_allowed(sender) { continue; }
                            let msg_id = event.pointer("/event/message/message_id").and_then(|v| v.as_str()).unwrap_or("");
                            if msg_id.is_empty() || self.seen(msg_id).await { continue; }
                            let chat_id = event.pointer("/event/message/chat_id").and_then(|v| v.as_str()).unwrap_or("");
                            let msg_type = event.pointer("/event/message/message_type").and_then(|v| v.as_str()).unwrap_or("");
                            let content_raw = event.pointer("/event/message/content").and_then(|v| v.as_str()).unwrap_or("");
                            let text = match msg_type {
                                "text" => serde_json::from_str::<serde_json::Value>(content_raw)
                                    .ok().and_then(|v| v.get("text").and_then(|t| t.as_str()).map(String::from)),
                                "post" => parse_post_text(content_raw),
                                _ => None,
                            };
                            let Some(text) = text else { continue };
                            if text.trim().is_empty() { continue; }
                            let ts = event.pointer("/event/message/create_time")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse::<u64>().ok())
                                .map(|ms| ms / 1000)
                                .unwrap_or_else(|| {
                                    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
                                });
                            let alias = if self.cfg.alias.is_empty() { None } else { Some(self.cfg.alias.clone()) };
                            let inbound = InboundMessage {
                                id: msg_id.to_string(),
                                sender: sender.to_string(),
                                sender_id: Some(sender.to_string()),
                                reply_target: chat_id.to_string(),
                                content: text,
                                channel: "lark".to_string(),
                                alias,
                                timestamp: ts,
                            };
                            if tx.send(inbound).await.is_err() { anyhow::bail!("Lark dispatch channel closed"); }
                        }
                        Ok(WsMsg::Text(_)) => {}
                        Ok(WsMsg::Pong(_)) | Ok(WsMsg::Frame(_)) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        anyhow::bail!("Lark WebSocket stream ended")
    }
}

use std::time::{SystemTime, UNIX_EPOCH};

fn parse_post_text(content: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(content).ok()?;
    let body = v.get("zh_cn").or_else(|| v.get("en_us")).unwrap_or(&v);
    let mut out = String::new();
    if let Some(title) = body.get("title").and_then(|t| t.as_str()) {
        out.push_str(title);
        out.push('\n');
    }
    if let Some(blocks) = body.get("content").and_then(|c| c.as_array()) {
        for block in blocks {
            if let Some(elements) = block.as_array() {
                for el in elements {
                    let tag = el.get("tag").and_then(|t| t.as_str()).unwrap_or("");
                    let txt = match tag {
                        "text" | "a" => el.get("text").and_then(|t| t.as_str()),
                        "at" => el.get("user_name").and_then(|t| t.as_str()),
                        _ => None,
                    };
                    if let Some(t) = txt {
                        out.push_str(t);
                    }
                }
                out.push('\n');
            }
        }
    }
    let s = out.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pbframe_roundtrip() {
        let f = PbFrame {
            seq_id: 1,
            service: 12345,
            method: 0,
            headers: vec![PbHeader {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        };
        let enc = f.encode();
        let dec = PbFrame::decode(&enc).unwrap();
        assert_eq!(dec.seq_id, 1);
        assert_eq!(dec.service, 12345);
        assert_eq!(dec.method, 0);
        assert_eq!(dec.header("type"), Some("ping"));
    }

    #[test]
    fn test_pbframe_payload_roundtrip() {
        let f = PbFrame {
            seq_id: 7,
            method: 1,
            payload: Some(b"hello".to_vec()),
            ..Default::default()
        };
        let dec = PbFrame::decode(&f.encode()).unwrap();
        assert_eq!(dec.payload.as_deref(), Some(&b"hello"[..]));
    }

    #[test]
    fn test_parse_post() {
        let json = r#"{"title":"T","content":[[{"tag":"text","text":"hello"},{"tag":"at","user_name":"Bob"}]]}"#;
        assert_eq!(parse_post_text(json).unwrap(), "T\nhelloBob");
    }
}
