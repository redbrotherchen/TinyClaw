# TinyClaw 项目记忆

> TinyClaw（飞牛 NAS 上的 AI 助手 / 精简版 ZeroClaw 移植）关键改动与复查要点。
> 仓库地址：https://github.com/redbrotherchen/TinyClaw
> 本文最后更新：2026-12-20 16:03

---

## 1. 仓库定位

- TinyClaw 是一个**独立的小项目**（不要和 `workspace/zeroclaw` 官方 fork、`workspace/zeroclaw-fnos` 打包壳混为一谈）。
- 代码在 `src/`，前端 WebUI 在 `examples/admin.html`（同时复制进 `fpk/project/app/examples/admin.html`），打包配置在 `fpk/`。
- 版本线：`15.3.0-N`（基础版 15.3.0，归入 `0a142e5`），当前 **15.3.0-17**。
- 打包产物：`fpk/dist/tinyclaw_15.3.0-N_{x86,arm}.fpk`（x86/arm 双架构，musl 静态）。
- 运行三件套：HTTP 管理口 `18801`（WebUI）、gateway WS `18790`（对话走这里）、可选 IM channel。

---

## 2. provider 模块（v15.3.0-12 引入，核心改动）

### 2.1 背景
`0a142e5 feat(v15.3.0-12): provider trait (66 families), 5 IM channels, config persistence & WebUI panels` 一次性引入：provider trait、5 个 IM channel、配置持久化、WebUI 面板。其中 **provider 模块是核心**，从 ZeroClaw 的 provider 层精简移植而来，落在 `src/agent/provider.rs`（初始提交约 1318 行）。

### 2.2 设计原则（文件头注释原意）
只保留和 LLM API 对话真正相关的四件事：
- **url** — family → 默认 base URL 表（`api_base` 可覆盖）
- **key** — 一个认证方式开关（Bearer / x-api-key / none）
- **modellist** — 配了 key 后动态 `GET {url}/models`
- **modelID** — 配置的 model id，原样发给 API

外加一个 **failback**：配置的 URL 失败时重试 family 默认 endpoint。
**明确不移植**：routing、max_tokens 调优、context-window 探测/定价/catalog（这些属于 runtime）。

### 2.3 关键类型与函数
| 项 | 作用 |
|---|---|
| `AuthStyle` | `Bearer` / `XApiKey` / `None`，`default_headers()` 生成认证头 |
| `ProviderSpec` | 一个 family 的静态描述：family / display / default_url / auth |
| `LlmProvider` trait | provider 契约；transport（认证头、URL failback、JSON POST、model 列表）有默认实现，wire-format 细节交给各 family |
| `ToolCallSpec` / `ChatReply` | 跨 wire format 归一化的工具调用 / 聊天回复 |
| `CompatProvider` | OpenAI-compatible 家族（占绝大多数），`legacy_versioned_path` 仅 openai family 用 |
| `AnthropicProvider` / `OllamaProvider` | 各自独立实现 |
| `COMPAT_FAMILIES` | family → default_url 表（`src/agent/provider.rs` 约 742–1124 行，71 条 `ProviderSpec::new`，提交说明称 66 families） |
| `resolve_spec(family)` | 别名归一化（kimi→moonshot、zhipu/glm-cn→glm、dashscope→qwen、volcengine→doubao 等）；Anthropic/Ollama 特殊处理 |
| `family_from_model(model_id)` | 无显式 family 时按 model id 前缀猜（claude→anthropic、gpt/o1/o3→openai、deepseek、glm、qwen、kimi、grok、gemini、llama/qwen2.5/phi→ollama，兜底 openai） |
| `build_provider(family, model_id, api_key, api_base)` | 组装 provider：显式 family 优先，否则猜；`api_base` 覆盖默认 URL |
| `sanitize_base_url(raw)` | 清理误粘贴的粘连 api_base（两段 http(s) URL 拼一起），见 §3 |
| `join_url(base, path)` | base + path 拼接（去掉重复斜杠） |

### 2.4 配置形态（config.json / WebUI）
```json
{ "agent": { "apiBase": "http://172.16.130.54:17863/v1", "model": "cn:hy4flash", "provider": null } }
```
- `provider` 为 null 时走 `family_from_model` 猜测。
- 实测用户环境：`apiBase` 干净、`provider=null`、`model=cn:hy4flash`（猜成 openai/compat family），后端 vLLM 在 `172.16.130.54:17863/v1`，`/v1/chat/completions` 与 `/v1/models` 均 HTTP 200。

---

## 3. provider 相关 bug 修复线（15 → 16 → 17）

> 教训：前两次（15/16）猜"配置粘连"修 `sanitize_base_url` 方向**全修错了地方**；真正根因在 17 才定位到。遇到"URL 粘连/拼错"要在**发送层实测抓真实 URL**，别只看配置猜。

| 版本 | 提交 | 内容 |
|---|---|---|
| 15.3.0-15 | `66977cd` | chat WS 直连 gateway `:18790`（原来连错）；sanitize 粘连 apiBase |
| 15.3.0-16 | `6fc5aab` | 加载/保存时修复粘连 apiBase，保留真实 endpoint |
| 15.3.0-17 | `cc84346` | **真正根因**：`chat_path()` 契约修复（见下） |

### 3.1 真正根因（cc84346，v15.3.0-17）
- 报错：`error sending request for url (https://api.openai.com/v1http://172.16.130.54:17863/v1/chat/completions)`，配置却是干净的。
- 根因：`CompatProvider::chat_path()` 返回 `self.chat_url()`（**完整 URL**），但 `post_json()`（provider.rs ~158 行）内部 `join_url(endpoint_base, path)` 又把 chat_path 拼到 endpoint base 上 → `https://api.openai.com/v1`（fallback base）+ `http://172.16.../v1/chat/completions`（完整 URL）粘连。聊天实际走 `chat_with_tools`（~620 行）`post_json(&self.chat_path(), ...)`；`simple_chat`（~434 行）也曾传 `chat_url()`。
- 修复：`chat_path()` 改为返回**相对路径**（base 末尾已是 v1/v4 → `/chat/completions`；裸 host → `/v1/chat/completions`）；`chat_url()` 改为 `{base}{chat_path()}` 派生，两处不再漂移；`simple_chat` 统一用 `chat_path()`。
- 回归测试：新增 `chat_path_is_relative_never_full_url` / `chat_url_no_double_v1_for_openai` / `build_provider_uses_configured_base_for_guessed_family`，provider 单测 **11/11 通过**。

### 3.2 端到端验证方法（重要，以后照做）
- 本地 CDP = `127.0.0.1:16002`（Chrome 157），WebUI = `http://127.0.0.1:18801/admin/admin.html`（curl `/api/config` 更直接）。
- 运行实例属 `tinyclaw` 用户（`./tiny_claw`），zeroclaw 用户无 sudo，**无法替换**。
- 验证法：用新编译二进制在临时 HOME 起实例——`TINYCLAW_HTTP_PORT=18899` + config `gateway.bind=0.0.0.0:18791`（避开 18790 占用）；写纯标准库 WS 客户端连 `ws://127.0.0.1:18791` 发 JSON-RPC `{"id":"1","method":"agent.turn","params":{"message":"你好","sessionKey":"..."}}`。
- 修复前 → `NETWORK_ERROR` + 粘连 URL；修复后 → 正常 reply「你好！我是 TinyClaw…测试成功」。**铁证**。
- 注意：admin.html 前端 WS 硬编码 `:18790`；CDP 技能脚本 `cdp_client.py` 旧版不支持 CDP_HOST，本地 16002 直接用 `CDP_PORT=16002`。

---

## 4. 打包流程

```bash
# 交叉编译（x86 / arm，musl 静态）
W=/vol1/@appshare/ZeroClaw/.zeroclaw/agents/zeroclaw/workspace/TinyClaw
cd "$W"
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=x86_64-linux-musl-gcc \
RUSTFLAGS='-C target-feature=+crt-static' \
cargo build --release --target x86_64-unknown-linux-musl
# arm 同理，换 aarch64-linux-musl-gcc / aarch64-unknown-linux-musl

# 打 fpk（本地二进制放 build-binaries/，验包用 .fnpack-home 签名）
cp target/x86_64-unknown-linux-musl/release/tiny_claw \
   ../build-binaries/tiny_claw_x86_64_musl
cd fpk && FNPACK=$(command -v fnpack) FNPACK_HOME=../.fnpack-home \
  ./build.sh x86 15.3.0-N
```
- 验包：`tar -xzf dist/tinyclaw_15.3.0-N_x86.fpk` 查 `manifest`（version / `service_port=18801,18790`）+ `META-INF/`（checksums.json / developer.crt / signature.json）。
- **必须签名**（未签名 CLI 安装会失败）；证书在 `workspace/.fnpack-home`。

---

## 5. 操作备忘（踩坑）

- **推送 GitHub 偶发超时**：`git -c http.version=HTTP/1.1 push origin master`，第一次常空输出超时，重试即可（15/16/17 三次都是第 2 次成功）。
- **仓库已清理**（2026-12-20，commit `4ae83c2`）：移出 `.idea/` 和 `tarpaulin-report.json`（他人机器生成的覆盖率报告，含绝对路径+源码快照），加入 `.gitignore`；磁盘文件移到 `.cleanup-trash-20261220/`（可恢复）。
- **本地垃圾**（被 gitignore，不进版本库）：`target/` 9.3G（编译缓存，别删）、`fpk/dist/`、`Cargo.lock.bak`、`admin_*.jpg`、`build.log`、`runtime.log/pid`。
- **commit 线**：`0a142e5`(provider+channels 初始) → `66977cd`(15) → `6fc5aab`(16) → `cc84346`(17 根因) → `fcd57fb`(manifest 17) → `4ae83c2`(清理)。

---

## 6. 复查命令速查

```bash
W=/vol1/@appshare/ZeroClaw/.zeroclaw/agents/zeroclaw/workspace/TinyClaw
git -C "$W" log --oneline -8                     # 最近提交
git -C "$W" status -sb                           # 同步状态
grep -n 'fn chat_path\|fn chat_url' "$W/src/agent/provider.rs"   # provider 关键函数
cd "$W" && cargo test agent::provider::tests --lib              # provider 单测（11 项）
curl -s --noproxy '*' http://127.0.0.1:18801/api/config         # 运行实例配置
curl -s --noproxy '*' http://127.0.0.1:18801/api/status         # 运行实例状态
```
