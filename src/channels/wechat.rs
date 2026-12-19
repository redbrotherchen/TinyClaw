//! WeChat personal iLink Bot channel adapter. Ported from ZeroClaw's wechat
//! channel. Pure HTTP + long polling (no WebSocket), QR-code login, AES-128-ECB
//! media decryption.
//!
//! Protocol:
//!   - GET  /ilink/bot/get_bot_qrcode?bot_type=3   -> qrcode (+img url)
//!   - GET  /ilink/bot/get_qrcode_status?qrcode=.. -> status/confirmed token
//!   - POST /ilink/bot/getupdates                  -> long-poll messages
//!   - POST /ilink/bot/sendmessage                 -> send reply
//!   - POST /ilink/bot/getuploadurl + CDN upload   -> media (optional)

use super::{Channel, InboundMessage, OutboundMessage};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyInit};
use async_trait::async_trait;
use base64::Engine as _;
use sha2::Digest;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use uuid::Uuid;

const DEFAULT_BASE: &str = "https://ilinkai.weixin.qq.com";
const DEFAULT_CDN: &str = "https://novac2c.cdn.weixin.qq.com/c2c";
const LONG_POLL_MS: u64 = 35_000;
const VERSION: &str = "15.3.0";

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct WeChatConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub cdn_base_url: Option<String>,
    /// Directory for account.json / sync.json state.
    #[serde(default)]
    pub state_dir: Option<String>,
    /// Allowlist of user ids. Empty = allow all.
    #[serde(default)]
    pub allowed_users: Vec<String>,
}

type Aes128EcbDec = ecb::Decryptor<aes::Aes128>;

pub struct WeChatChannel {
    cfg: WeChatConfig,
    token: Arc<RwLock<Option<String>>>,
    cursor: Arc<RwLock<String>>,
    context_tokens: Arc<RwLock<HashMap<String, String>>>,
}

impl WeChatChannel {
    pub fn new(cfg: WeChatConfig) -> Self {
        Self {
            cfg,
            token: Arc::new(RwLock::new(None)),
            cursor: Arc::new(RwLock::new(String::new())),
            context_tokens: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn base(&self) -> String {
        self.cfg
            .api_base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE.to_string())
            .trim_end_matches('/')
            .to_string()
    }
    fn api_url(&self, endpoint: &str) -> String {
        format!("{}/ilink/bot/{}", self.base(), endpoint)
    }
    fn cdn(&self) -> String {
        self.cfg
            .cdn_base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_CDN.to_string())
            .trim_end_matches('/')
            .to_string()
    }
    fn state_dir(&self) -> PathBuf {
        self.cfg
            .state_dir
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("tiny_claw")
                    .join("wechat")
            })
    }

    fn headers(&self, token: Option<&str>) -> reqwest::header::HeaderMap {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("Content-Type", "application/json".parse().unwrap());
        h.insert("authorizationtype", "ilink_bot_token".parse().unwrap());
        // x-wechat-uin: base64 of a random u32 as decimal string.
        let uin = rand::random::<u32>().to_string();
        if let Ok(v) = base64::engine::general_purpose::STANDARD
            .encode(uin)
            .parse()
        {
            h.insert("x-wechat-uin", v);
        }
        if let Some(t) = token {
            if let Ok(v) = format!("Bearer {t}").parse() {
                h.insert("Authorization", v);
            }
        }
        h
    }

    fn base_info() -> serde_json::Value {
        serde_json::json!({ "channel_version": VERSION })
    }

    async fn ensure_login(&self) -> anyhow::Result<String> {
        {
            let t = self.token.read().await;
            if let Some(tok) = t.as_ref() {
                return Ok(tok.clone());
            }
        }
        // Try to restore persisted token.
        let account_path = self.state_dir().join("account.json");
        if let Ok(data) = tokio::fs::read_to_string(&account_path).await {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) {
                if let Some(tok) = v.get("token").and_then(|t| t.as_str()) {
                    if !tok.is_empty() {
                        *self.token.write().await = Some(tok.to_string());
                        tracing::info!("wechat: restored token from {}", account_path.display());
                        return Ok(tok.to_string());
                    }
                }
            }
        }
        // QR login.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(40))
            .build()?;
        let resp = client
            .get(format!(
                "{}/ilink/bot/get_bot_qrcode?bot_type=3",
                self.base()
            ))
            .send()
            .await?;
        let body: serde_json::Value = resp.json().await?;
        let qrcode = body
            .get("qrcode")
            .and_then(|q| q.as_str())
            .ok_or_else(|| anyhow::anyhow!("no qrcode in response"))?;
        let display_url = body
            .get("qrcode_img_content")
            .and_then(|u| u.as_str())
            .unwrap_or(qrcode);
        tracing::info!("wechat: scan QR to login => {display_url}");
        eprintln!("[TinyClaw WeChat] 请用微信扫描二维码登录：\n{display_url}");

        // Poll status up to 480s.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(480);
        while tokio::time::Instant::now() < deadline {
            let resp = client
                .get(format!("{}/ilink/bot/get_qrcode_status", self.base()))
                .query(&[("qrcode", qrcode)])
                .header("ilink-app-clientversion", "1")
                .send()
                .await;
            if let Ok(resp) = resp {
                if let Ok(v) = resp.json::<serde_json::Value>().await {
                    match v.get("status").and_then(|s| s.as_str()).unwrap_or("") {
                        "confirmed" => {
                            let tok = v
                                .get("bot_token")
                                .and_then(|t| t.as_str())
                                .ok_or_else(|| anyhow::anyhow!("no bot_token"))?;
                            let account_id =
                                v.get("ilink_bot_id").and_then(|t| t.as_str()).unwrap_or("");
                            let user_id = v.get("ilink_user_id").and_then(|t| t.as_str());
                            // Persist.
                            let _ = tokio::fs::create_dir_all(self.state_dir()).await;
                            let account = serde_json::json!({
                                "token": tok,
                                "account_id": account_id,
                                "user_id": user_id,
                                "saved_at": std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(),
                            });
                            let _ = tokio::fs::write(&account_path, account.to_string()).await;
                            if let Some(uid) = user_id {
                                self.context_tokens
                                    .write()
                                    .await
                                    .entry(uid.to_string())
                                    .or_default();
                            }
                            *self.token.write().await = Some(tok.to_string());
                            tracing::info!("wechat: login confirmed");
                            return Ok(tok.to_string());
                        }
                        "expired" => {
                            anyhow::bail!("wechat QR code expired; please restart");
                        }
                        _ => {}
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        anyhow::bail!("wechat QR login timed out")
    }

    fn is_allowed(&self, user: &str) -> bool {
        self.cfg.allowed_users.is_empty()
            || self.cfg.allowed_users.iter().any(|u| u == "*" || u == user)
    }

    /// Parse AES key: hex(32) | base64(16 bytes) | base64(hex).
    fn parse_aes_key(raw: &str) -> Option<[u8; 16]> {
        if raw.len() == 32 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(v) = hex::decode(raw) {
                if v.len() == 16 {
                    let mut k = [0u8; 16];
                    k.copy_from_slice(&v);
                    return Some(k);
                }
            }
        }
        if let Ok(v) = base64::engine::general_purpose::STANDARD.decode(raw) {
            if v.len() == 16 {
                let mut k = [0u8; 16];
                k.copy_from_slice(&v);
                return Some(k);
            }
            if let Ok(s) = std::str::from_utf8(&v) {
                if s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit()) {
                    if let Ok(kv) = hex::decode(s) {
                        if kv.len() == 16 {
                            let mut k = [0u8; 16];
                            k.copy_from_slice(&kv);
                            return Some(k);
                        }
                    }
                }
            }
        }
        None
    }

    async fn download_media(&self, param: &str, aes_key: Option<&str>) -> Option<Vec<u8>> {
        let url = format!(
            "{}/download?encrypted_query_param={}",
            self.cdn(),
            urlencoding::encode(param)
        );
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .ok()?;
        let resp = client.get(&url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let mut bytes = resp.bytes().await.ok()?.to_vec();
        if bytes.len() > 100 * 1024 * 1024 {
            return None;
        }
        if let Some(raw) = aes_key {
            if let Some(key) = Self::parse_aes_key(raw) {
                let decryptor = Aes128EcbDec::new(&key.into());
                if let Ok(plain) = decryptor.decrypt_padded_mut::<Pkcs7>(&mut bytes) {
                    return Some(plain.to_vec());
                }
                return None;
            }
        }
        Some(bytes)
    }
}

#[async_trait]
impl Channel for WeChatChannel {
    fn name(&self) -> &str {
        "wechat"
    }
    fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    async fn send(&self, msg: &OutboundMessage) -> anyhow::Result<()> {
        let token = self.ensure_login().await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        let context_token = self
            .context_tokens
            .read()
            .await
            .get(&msg.recipient)
            .cloned()
            .unwrap_or_default();
        // Convert markdown-ish content to plain text (strip markers).
        let text = plain_text(&msg.content);
        let body = serde_json::json!({
            "msg": {
                "from_user_id": "",
                "to_user_id": msg.recipient,
                "client_id": format!("tinyclaw-{}", Uuid::new_v4()),
                "message_type": 2,
                "message_state": 2,
                "item_list": [{ "type": 1, "text_item": { "text": text } }],
                "context_token": context_token,
            },
            "base_info": Self::base_info(),
        });
        let resp = client
            .post(self.api_url("sendmessage"))
            .headers(self.headers(Some(&token)))
            .json(&body)
            .send()
            .await?;
        let data: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        if !data.is_null() {
            let ret = data.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
            let errcode = data.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
            if ret != 0 || errcode != 0 {
                anyhow::bail!(
                    "wechat send failed: ret={ret} errcode={errcode} errmsg={}",
                    data.get("errmsg").and_then(|v| v.as_str()).unwrap_or("")
                );
            }
        }
        Ok(())
    }

    async fn listen(&self, tx: tokio::sync::mpsc::Sender<InboundMessage>) -> anyhow::Result<()> {
        let token = self.ensure_login().await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(LONG_POLL_MS + 5_000))
            .build()?;
        let mut failures = 0u32;

        loop {
            let cursor = self.cursor.read().await.clone();
            let body = serde_json::json!({
                "get_updates_buf": cursor,
                "base_info": Self::base_info(),
            });
            let resp = client
                .post(self.api_url("getupdates"))
                .headers(self.headers(Some(&token)))
                .json(&body)
                .send()
                .await;
            let resp = match resp {
                Ok(r) => r,
                Err(_) => {
                    failures += 1;
                    let delay = if failures < 3 { 2 } else { 30 };
                    if failures >= 3 {
                        failures = 0;
                    }
                    tokio::time::sleep(Duration::from_secs(delay)).await;
                    continue;
                }
            };
            let data: serde_json::Value = match resp.json().await {
                Ok(v) => v,
                Err(_) => {
                    failures += 1;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            let ret = data.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
            let errcode = data.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
            if ret == -14 || errcode == -14 {
                *self.token.write().await = None;
                anyhow::bail!("wechat session expired; re-login required");
            }
            if ret != 0 || errcode != 0 {
                failures += 1;
                let delay = if failures < 3 { 2 } else { 30 };
                if failures >= 3 {
                    failures = 0;
                }
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
            failures = 0;

            let msgs = data
                .get("msgs")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            let mut all_delivered = true;
            for (idx, m) in msgs.iter().enumerate() {
                let from = m.get("from_user_id").and_then(|v| v.as_str()).unwrap_or("");
                if from.is_empty() || !self.is_allowed(from) {
                    continue;
                }
                let msg_id = m
                    .get("message_id")
                    .and_then(|v| {
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.as_u64().map(|n| n.to_string()))
                    })
                    .unwrap_or_else(|| {
                        let mut d = sha2::Sha256::new();
                        d.update(cursor.as_bytes());
                        d.update((idx as u64).to_le_bytes());
                        d.update(m.to_string().as_bytes());
                        format!("wechat_{}", hex::encode(&d.finalize()[..16]))
                    });
                // Cache context token.
                if let Some(ct) = m.get("context_token").and_then(|v| v.as_str()) {
                    if !ct.is_empty() {
                        self.context_tokens
                            .write()
                            .await
                            .insert(from.to_string(), ct.to_string());
                    }
                }
                // Parse text from item_list.
                let mut text = String::new();
                let items = m
                    .get("item_list")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                for item in &items {
                    let ty = item.get("type").and_then(|v| v.as_u64()).unwrap_or(0);
                    if ty == 1 {
                        if let Some(t) = item.pointer("/text_item/text").and_then(|v| v.as_str()) {
                            if let Some(ref_title) =
                                item.pointer("/ref_msg/title").and_then(|v| v.as_str())
                            {
                                if !ref_title.is_empty() {
                                    text.push_str(&format!("[引用: {ref_title}]\n"));
                                }
                            }
                            text.push_str(t);
                            break;
                        }
                    } else if ty == 3 {
                        if let Some(t) = item.pointer("/voice_item/text").and_then(|v| v.as_str()) {
                            if !t.is_empty() {
                                text.push_str(t);
                                break;
                            }
                        }
                    }
                }
                // Attachments (images/files) -> download and add markers.
                for item in &items {
                    let ty = item.get("type").and_then(|v| v.as_u64()).unwrap_or(0);
                    if !(2..=5).contains(&ty) {
                        continue;
                    }
                    let media = item
                        .pointer("/image_item/media")
                        .or_else(|| item.pointer("/file_item/media"))
                        .or_else(|| item.pointer("/video_item/media"))
                        .or_else(|| item.pointer("/voice_item/media"));
                    let Some(media) = media else { continue };
                    let param = media
                        .get("encrypt_query_param")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let key = item
                        .pointer("/image_item/aeskey")
                        .and_then(|v| v.as_str())
                        .or_else(|| media.get("aes_key").and_then(|v| v.as_str()));
                    if param.is_empty() {
                        continue;
                    }
                    if let Some(bytes) = self.download_media(param, key).await {
                        let dir = self.state_dir().join("files");
                        let _ = tokio::fs::create_dir_all(&dir).await;
                        let ext = match ty {
                            2 => "png",
                            5 => "mp4",
                            3 => "silk",
                            _ => "bin",
                        };
                        let path = dir.join(format!("{msg_id}.{ext}"));
                        if tokio::fs::write(&path, &bytes).await.is_ok() {
                            let marker = if ty == 2 { "IMAGE" } else { "DOCUMENT" };
                            text.push_str(&format!("\n[{marker}:{}]", path.display()));
                        }
                    }
                }
                if text.trim().is_empty() {
                    continue;
                }
                let alias = if self.cfg.alias.is_empty() {
                    None
                } else {
                    Some(self.cfg.alias.clone())
                };
                let inbound = InboundMessage {
                    id: msg_id,
                    sender: from.to_string(),
                    sender_id: Some(from.to_string()),
                    reply_target: from.to_string(),
                    content: text,
                    channel: "wechat".to_string(),
                    alias,
                    timestamp: m
                        .get("create_time_ms")
                        .and_then(|v| v.as_u64())
                        .map(|ms| ms / 1000)
                        .unwrap_or_else(|| {
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs()
                        }),
                };
                if tx.send(inbound).await.is_err() {
                    all_delivered = false;
                    break;
                }
            }
            // Commit cursor only after all messages in the batch are delivered.
            if all_delivered {
                if let Some(next) = data.get("get_updates_buf").and_then(|v| v.as_str()) {
                    if !next.is_empty() {
                        *self.cursor.write().await = next.to_string();
                        let sync_path = self.state_dir().join("sync.json");
                        let sync = serde_json::json!({
                            "get_updates_buf": next,
                            "context_tokens": *self.context_tokens.read().await,
                        });
                        let _ = tokio::fs::write(&sync_path, sync.to_string()).await;
                    }
                }
            }
        }
    }
}

/// Convert markdown-ish agent output to plain text for WeChat.
fn plain_text(content: &str) -> String {
    let mut s = content.to_string();
    // Strip [IMAGE:...] / [DOCUMENT:...] markers (no upload in this port).
    for tag in ["IMAGE", "DOCUMENT", "VIDEO", "VOICE"] {
        while let Some(start) = s.find(&format!("[{tag}:")) {
            if let Some(end) = s[start..].find(']') {
                s.replace_range(start..start + end + 1, "");
            } else {
                break;
            }
        }
    }
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_aes_key_hex() {
        let key = WeChatChannel::parse_aes_key("00112233445566778899aabbccddeeff");
        assert_eq!(
            key,
            Some([
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff
            ])
        );
    }

    #[test]
    fn test_plain_text() {
        assert_eq!(plain_text("hello [IMAGE:/tmp/a.png] world"), "hello  world");
    }

    #[test]
    fn test_api_url() {
        let c = WeChatChannel::new(WeChatConfig::default());
        assert_eq!(
            c.api_url("getupdates"),
            format!("{DEFAULT_BASE}/ilink/bot/getupdates")
        );
    }
}
