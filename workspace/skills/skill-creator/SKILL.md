---
name: skill-creator
description: 创建、安装、适配和管理 TinyClaw 技能（兼容 ClawHub SKILL.md 规范）。当用户要求新建技能、把重复工作流做成技能、从 ClawHub 或本地压缩包安装技能、把外部技能适配到 TinyClaw、修改/删除/启用/禁用技能，或排查技能不生效时使用。
---

# Skill Creator（TinyClaw 版）

## 先记住一件事：技能有两种形态

- **ClawHub / Agent Skills 包**：一个目录，核心是 `SKILL.md`（YAML frontmatter + Markdown 正文），可带 `scripts/`、`references/`、`assets/`。这是**创作与交换**格式。
- **TinyClaw 运行时**：**不扫描 SKILL.md 目录**。技能只存在于 `SkillRegistry` 的 JSON 注册表（`skills.json`），通过 HTTP API 读写。只有**当前会话已启用**的技能，其 `instructions` 才会被拼进系统提示词。

> SKILL.md 负责写清楚 → API 负责装进去 → 会话启用才会生效。

默认服务：`http://172.16.130.54:18801`（管理界面 `/admin/admin.html`）。下文用 `$BASE` 指代；换机器先确认地址。细节见 `<workspace>/skills/skill-creator/references/tinyclaw-api.md`。

## 工作流（按顺序，明显不适用才跳过）

### 1. 用具体例子想清楚技能

问清楚（或自己生成并验证）：用户会怎么说？要完成什么？什么情况**不该**触发？不要一次问太多，先问最关键的。得到「触发语 → 期望行为」的清晰映射再动手。

### 2. 规划可复用资源

对每个例子自问「从零执行要重复写什么」：

| 重复的东西 | 放哪里 |
|---|---|
| 每次都要重写、要求确定性的脚本 | `scripts/` |
| 需要时再读的文档、schema、API 说明（>10k 词要给 grep 提示） | `references/` |
| 输出里要用的模板、图片、字体、样板工程 | `assets/` |

只建真正需要的目录；不要 README / CHANGELOG / 安装指南等辅助文档。

### 3. 写 SKILL.md（ClawHub 规范）

- 目录名 = 技能名：小写字母、数字、连字符，≤64 字符；**纯数字名必须加引号**（`name: "12306"`），否则 YAML 解析成整数会被跳过。
- frontmatter 至少 `name` + `description`。TinyClaw 只认这两个字段，ClawHub 的 `version` / `metadata.tags` / `allowed-tools` 等可保留作交换，但安装时不会进注册表。
- `description` 是**唯一触发机制**：同时写「做什么」和「什么时候用」（含中英文触发词），不要写在正文的「何时使用」章节里——正文触发后才加载。
- 正文用祈使句，默认智能体已经很聪明，只写它不知道的；目标 <500 行。
- 渐进披露：核心流程留正文，变体细节拆到 `references/`，并从正文明确链接、写明何时读；引用只做一层，避免深嵌套。

模板：

```markdown
---
name: my-skill
description: 做什么 + 什么时候用（中文/English 触发词都写进来）。
---

# My Skill

## 快速开始
核心工作流（命令/步骤）。

## 进阶
- 详细 API：见 [references/api.md](references/api.md)
```

写到这里用第 5 步的安装脚本 `--dry-run` 校验结构。

### 4. 适配成 TinyClaw 技能（关键）

TinyClaw 运行时**只吃 7 个字段**，且**不会自动加载包内资源**——所以安装脚本做两件事：① 把**整个包**复制到工作区 `skills/<name>/`；② 把 SKILL.md 压平成 7 字段写进注册表，并在 `instructions` 开头注入 `SKILL_DIR` 等变量、把正文相对路径改写成绝对路径。

| SKILL.md / 包 | TinyClaw `SkillInfo` | 适配要点 |
|---|---|---|
| `name` | `name` | 同上；同名会 409，先查 `GET /api/skills` |
| `description` | `description` | 触发用；注册表里也用于推荐 |
| 正文全文 | `instructions` | 整段塞进去；前面加 `SKILL_DIR` 变量块，相对路径自动改绝对 |
| `allowed-tools` / 实际用法 | `tool_names` | 必须换成本机真实工具名；见下 |
| `metadata.tags` | `tags` | 逗号分隔字符串数组 |
| 常用多步流程 | `templates[]` | 可选：`name/description/steps/required_tools/example` |
| 需要默认生效 | `enabled_by_default` | 每个新会话都注入，占 context；默认 `false`，按需逐会话启用 |
| `scripts/` `references/` `assets/` `data/` 配置/客户端脚本/小依赖库 | **不进注册表** | 全部复制到 `SKILL_DIR`，正文用 `$SKILL_DIR/...` 引用 |
| 大依赖（`node_modules`/`site-packages`/`venv` 等） | 不复制 | `--deps-keep-source` 保留源路径，注入 `DEPS_*` 变量引用 |

`allowed-tools` → 本机工具名映射：`Read→read_file`、`Write→write_file`、`Edit→sed_file`、`Bash→exec`、`Glob→glob`、`Grep→grep`、`WebFetch→http_request`、`WebSearch→web_search`。完整工具清单和审批规则见 `<workspace>/skills/skill-creator/references/tinyclaw-api.md`。

**适配硬规则**：`instructions` 里的相对路径在 TinyClaw 里不会自动解析——安装脚本会写绝对路径或 `$SKILL_DIR/...`；手写时务必照做。版本/作者等元数据挪进正文或丢弃，注册表没有对应字段。

### 5. 安装（API 优先，别用自然语言让 Agent 自己装）

实测：直接让 Agent「安装技能」会进入 exec 探查循环、反复审批却装不上。**直接用安装脚本**：

```bash
SRC=/path/to/my-skill                  # 含 SKILL.md 的源目录
BASE=http://172.16.130.54:18801
INSTALLER=<workspace>/skills/skill-creator/scripts/install_skill.py

# 先看计划：会复制哪些文件、目标目录、将提交的 payload（不发网络、不复制）
python3 "$INSTALLER" "$SRC" --api-base "$BASE" --tool-names exec,read_file --dry-run
# 正式安装：整包复制到 <workspace>/skills/<name>/，再 POST/PUT 注册表
python3 "$INSTALLER" "$SRC" --api-base "$BASE" --tool-names exec,read_file --tags foo,bar
# 大依赖库留在源路径，只注入 DEPS_* 变量（如 node_modules/site-packages/venv）
python3 "$INSTALLER" "$SRC" --api-base "$BASE" --tool-names exec --deps-keep-source
# 自定义目标目录 / 顺手在指定会话启用
python3 "$INSTALLER" "$SRC" --workspace-skills /other/workspace/skills --session-id <session_id>
```

脚本行为：
- 目标目录默认从 `GET /api/config` 的 `agent.workspace` 推断（`<workspace>/skills/<name>`），可用 `--workspace-skills` 覆盖。
- 复制 `SKILL.md`、`README*`、`scripts/`、`references/`、`assets/`、`data/`、配置、客户端脚本、小依赖库；跳过 `.bak`/`.pyc`/缓存。
- `instructions` 开头注入：`SKILL_DIR=<绝对目标路径>`、`WORKSPACE_SKILLS=<...>`；正文的相对路径（Markdown 链接、反引号里的 `scripts/...` 等、`见 xxx.md`）自动改写为绝对路径。
- `--deps-keep-source`：匹配 `node_modules/site-packages/venv/.venv/__pycache__` 的目录**不复制**，注入 `DEPS_<name>=<源绝对路径>`，正文用变量引用（如 `NODE_PATH=$DEPS_NODE_MODULES`、`PYTHONPATH=$DEPS_SITE_PACKAGES`）。

脚本不可用时手写等价请求（此时需自己把包复制到工作区、自己写绝对路径）：

```bash
curl -sS -X POST "$BASE/api/skills" -H 'Content-Type: application/json' \
  -d '{"name":"my-skill","description":"何时用","instructions":"SKILL_DIR=/...\n正文...","tool_names":["exec"],"enabled_by_default":false,"tags":[],"templates":[]}'
```

从 ClawHub/zip 安装：先 `unzip` 或 `npx clawhub install` 拿到含 `SKILL.md` 的目录，把它作为 `$SRC` 走上面流程。格式细节与示例见 `<workspace>/skills/skill-creator/references/clawhub-format.md`。

**验证**：① `ls <workspace>/skills/<name>/` 含 SKILL.md 与全部资源；② `curl -sS "$BASE/api/skills/my-skill"` 返回 200 且 `instructions` 里的路径正确。

### 6. 管理

```bash
GET    $BASE/api/skills                          # 列出（含内置技能）
GET    $BASE/api/skills/{name}                   # 查看
PUT    $BASE/api/skills/{name}                   # 更新（整个对象覆盖）
DELETE $BASE/api/skills/{name}                   # 删除自定义技能
GET    $BASE/api/sessions/{id}/skills            # 会话已启用/可用技能
PUT    $BASE/api/sessions/{id}/skills/{name}     # 该会话启用
DELETE $BASE/api/sessions/{id}/skills/{name}     # 该会话禁用
GET    $BASE/api/sessions/{id}/skill-recommendations
```

WebUI 的「技能管理」面板可创建/查看（创建表单没有 tags/templates 字段，复杂技能用 API）。完整端点、状态码、系统提示词注入格式见 `<workspace>/skills/skill-creator/references/tinyclaw-api.md`。

### 7. 验证与迭代

用一个真实任务试用：触发是否正确？指令是否足够？是否多注入了废话？发现问题就改 `SKILL.md`（源文件）再 PUT 更新注册表，重新验证。脚本改动要真跑一遍。

## 坑（源码确认，别踩）

- **安装 ≠ 生效**：`generate_context_prompt()` 只拼接「该会话 active」的技能。装完必须在目标会话启用，或设 `enabled_by_default: true`。
- **内置技能**（`file_ops`/`code_analysis`/`system_ops`/`web_search`/`diff_compare`）不可删除；改它们虽能写进 JSON，但重启时会被内置版本覆盖，别改。
- **`tool_names` 只是提示，不是权限闸门**：工具始终可用；真正约束是审批——只读工具、workspace 内写、以及 exec 里的安全只读/归档命令（`cat/ls/grep/find/...`、`unzip -l/-p`、`zip -l`、`gzip -l`、`gunzip -l`、`tar -tf`）自动放行，其余 exec 和写操作弹审批卡。`workspace` 只是 exec 的工作目录，不是沙箱。
- **改 `skills.json` 文件不会热加载**：注册表只在启动时读文件；运行中变更一律走 API。
- 同名技能 POST 返回 409；更新用 PUT，路径里的名字要和对象里的 `name` 一致。
- 纯数字名 YAML 不加引号会被当整数，技能被跳过。

## 参考文件

- `<workspace>/skills/skill-creator/references/tinyclaw-api.md`：API 契约、JSON 字段、持久化路径、注入格式、工具清单、WebUI 对照。排障/手写一个请求时读。
- `<workspace>/skills/skill-creator/references/clawhub-format.md`：ClawHub 包规范、字段映射、zip/CLI 获取方式、完整示例、校验清单。写/搬技能时读。
