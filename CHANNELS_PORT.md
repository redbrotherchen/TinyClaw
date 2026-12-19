# TinyClaw IM Channel 移植说明

从 ZeroClaw `crates/zeroclaw-channels` 移植了 5 个 IM channel，让 TinyClaw 原生支持 IM。
移植日期：2026-12-20。适配 TinyClaw v15.3.0。

## 架构

```
IM 平台 ──listen()──> InboundMessage ──mpsc──> run_dispatch_loop
                                                    │
                                                    ├─> Agent::send_message(session_key, text)
                                                    │      (等价于 JSON-RPC agent.turn)
                                                    └─> Channel::send(OutboundMessage) ──> IM 平台
```

- **抽象层**：`src/channels/mod.rs` 定义 `Channel` trait（`listen`/`send`）、`InboundMessage`、
  `OutboundMessage`、`ChannelManager`（spawn_channels / run_dispatch_loop）。
- **Session 映射**：`channel:<name>[.<alias>]:<reply_target>`，每个 IM 会话独立历史。
  例如 webhook = `webhook.test:thread-1`，QQ 群 = `qq.prod:group:xxx`。
- **与 JSON-RPC 无关**：channel 直接调 `Agent::send_message`，不走 WebSocket JSON-RPC。
  之前讨论的协议差异（错误码字符串 vs 数字等）只影响外部 JSON-RPC 客户端，不影响 IM 通道。

## 5 个 Channel 实现状态

| Channel | 文件 | 协议 | 状态 | 限制 |
|---|---|---|---|---|
| **webhook** | `webhook.rs` | HTTP POST 接收 + HMAC-SHA256 签名 + HTTP 发回复 | ✅ 完整 | — |
| **dingtalk** | `dingtalk.rs` | Stream WebSocket（gateway 注册 + ticket）+ sessionWebhook 回复 | ✅ 完整 | 需用户先发消息建立 webhook 会话 |
| **qq** | `qq.rs` | 官方 Bot API：token→gateway wss→op2 identify→心跳→C2C/GROUP 事件→HTTP 回复 | ✅ 完整 | 富媒体上传未实现（图片降级为文本）；无分片 |
| **lark（飞书）** | `lark.rs` | protobuf(pbbp2) 长连接 + varint 编解码 + Card 2.0 回复 | ✅ 完整 | 富文本 post 只解析 text/at；语音跳过；webhook 加密模式未实现 |
| **wechat（个人微信）** | `wechat.rs` | iLink Bot HTTP 长轮询 + 扫码登录 + AES-128-ECB 附件解密 | ✅ 完整 | 媒体上传未实现（附件只下载不发送）；二维码为文本 URL（无 ASCII 二维码渲染） |

所有 ZeroClaw 特有依赖（zeroclaw_log / attribution / pairing / i18n / transcription / proxy）
已移除。消息直接路由到 TinyClaw Agent。

## 配置格式

在 `~/.config/tiny_claw/config.json` 加 `channels` 段（snake_case 字段名）。
每个 channel 是**数组**，可配多个实例（用 alias 区分）。

```json
{
  "channels": {
    "webhook": [
      {
        "enabled": true,
        "alias": "test",
        "listen_port": 18080,
        "listen_path": "/webhook",
        "send_url": "https://example.com/reply",
        "send_method": "POST",
        "auth_header": null,
        "secret": "my-hmac-secret"
      }
    ],
    "dingtalk": [
      {
        "enabled": false,
        "alias": "default",
        "client_id": "dingxxxx",
        "client_secret": "secret",
        "allowed_users": []
      }
    ],
    "qq": [
      {
        "enabled": false,
        "alias": "default",
        "app_id": "1020xxxx",
        "app_secret": "secret",
        "bot_name": null
      }
    ],
    "lark": [
      {
        "enabled": false,
        "alias": "default",
        "app_id": "cli_xxxx",
        "app_secret": "secret",
        "lark": false,
        "mention_only": true,
        "allowed_users": []
      }
    ],
    "wechat": [
      {
        "enabled": false,
        "alias": "default",
        "api_base_url": null,
        "cdn_base_url": null,
        "state_dir": null,
        "allowed_users": []
      }
    ]
  }
}
```

### 字段说明

- **webhook**：`listen_port`/`listen_path` 接收端点；`send_url` 回复目标（null=不回传）；
  `secret` 配置后校验 `x-webhook-signature: sha256=<hex(hmac)>`，入站 body 格式
  `{"sender":"...","content":"...","thread_id":"..."}`。
- **dingtalk**：`client_id`/`client_secret` 来自钉钉开放平台 Stream 模式应用；
  `allowed_users` 为空=允许所有人，`["*"]`=全部，否则精确匹配 senderStaffId。
- **qq**：`app_id`/`app_secret` 来自 QQ 开放平台机器人；intents 固定 `1<<25 | 1<<30`。
- **lark**：`lark=true` 切国际版 open.larksuite.com，否则飞书 open.feishu.cn；
  `mention_only` 群聊是否要求 @bot（当前实现未强制检查 mentions，仅保留配置位）。
- **wechat**：无需凭据，首次启动打印二维码 URL，用微信扫码登录；token 存 `state_dir/account.json`。

## 验证结果（2026-12-20）

- ✅ musl 静态编译通过（`static-pie`，21MB → 现约 24MB）
- ✅ 10 个 channel 单元测试全过（protobuf 编解码、AES key 解析、marker 解析等）
- ✅ webhook 端到端：POST → HTTP 200 → `channel message -> agent` 日志 → agent 被调用
- ✅ session 隔离：不同 thread_id 生成不同 session key
- ✅ 主服务健康，内存 ~17MB，无泄漏
- ⚠️ 真实 IM 平台联调未做（需要各平台真实凭据）；agent 回复因无 API key 返回 403（预期）

## 二进制

`target/x86_64-unknown-linux-musl/release/tiny_claw`

编译命令：
```bash
SYS=$(rustc --print sysroot)
"$SYS/bin/zc-cargo-musl-amd64" build --release --target x86_64-unknown-linux-musl
```

## 已知限制 / 后续

1. 富媒体上传（QQ/微信发图片）未实现，出站图片降级为文本标记。
2. 飞书 `mention_only` 配置位尚未接入群聊 @ 检查逻辑（上游用 bot open_id 匹配 mentions）。
3. 微信二维码只打印 URL/载荷，未渲染 ASCII 二维码（可加 qrcode crate）。
4. channel 断线重连：QQ op=7/9、钉钉 stall、飞书 watchdog、微信 session 过期均会退出 listener，
   目前依赖外层重启；可加 supervisor 重连循环。
5. Cargo.toml 有 3 个 unused dependency 警告（prost/cbc/tokio-retry，无害）。
