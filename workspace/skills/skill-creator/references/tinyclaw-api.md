# TinyClaw 技能 API 与运行时参考（源码核实）

> 依据：`src/agent/skill.rs`、`skill_registry.rs`、`skill_manager.rs`、`src/http/routes.rs`、`src/gateway/messages.rs`、`src/main.rs`。版本随源码变化，改代码后请复核。

## 1. 数据模型（API 的 JSON 对象）

`SkillInfo`（`src/http/routes.rs`）：

```json
{
  "name": "my-skill",
  "description": "何时用；触发词",
  "instructions": "注入系统提示词的完整正文",
  "tool_names": ["exec", "read_file"],
  "enabled_by_default": false,
  "tags": ["demo"],
  "templates": [
    {
      "name": "do_thing",
      "description": "模板做什么",
      "steps": "1. ...\n2. ...",
      "required_tools": ["exec"],
      "example": "用户说 X 时"
    }
  ]
}
```

- `name`/`description`/`instructions` 必填；其余字段缺省为 `[]`/`false`（`#[serde(default)]`）。
- POST/PUT 的 body **整个对象覆盖**：PUT 时路径名只用来查存在性，真正写入的是 body 里的 `name`，两者要一致，否则会出现「查 A 改出 B」。
- 没有 `version` / `metadata` / `allowed-tools` 字段：传了会被忽略（serde 默认忽略未知字段），别指望它们生效。

## 2. 端点

默认 `BASE=http://172.16.130.54:18801`（管理页 `/admin/admin.html`）；若部署在 NAS 上换成实际地址。

| 方法 | 路径 | 行为 / 状态码 |
|---|---|---|
| GET | `/api/skills` | `{"skills":[...]}`，含内置技能 |
| GET | `/api/skills/{name}` | 200 对象 / 404 `{"error":"Skill not found"}` |
| POST | `/api/skills` | 201? 实际返回 200 `{"success":true,"name":...}`；同名 409（无 body） |
| PUT | `/api/skills/{name}` | 覆盖更新；不存在 404；失败 500 |
| DELETE | `/api/skills/{name}` | 删除并移除所有会话的启用标记；不存在 404 |
| GET | `/api/sessions/{id}/skills` | `active_skills`、`available_skills` |
| POST | `/api/sessions/{id}/skills` | body 是字符串数组，**整体替换** active 集合；无效名字被静默过滤 |
| PUT | `/api/sessions/{id}/skills/{name}` | 单技能启用；技能不存在 404 |
| DELETE | `/api/sessions/{id}/skills/{name}` | 单技能禁用（总是 200） |
| GET | `/api/sessions/{id}/skill-recommendations` | 基于历史的推荐 |
| GET | `/api/skills/tracker/report` | 效果追踪报告 |
| GET | `/api/skills/synergy` | 技能组合分析 |

WebUI「技能管理」面板的创建表单只提交 `name/description/instructions/tool_names/enabled_by_default/tags`，没有 templates；复杂技能用 API。

## 3. 持久化与加载时机

- `src/main.rs`：若 `persistence.skills_path` 非空（默认 `skills.json`），注册表路径 = 绝对路径直接使用，否则 = `gateway.data_dir` 或 `~/.local/share/tiny_claw`（`dirs::data_dir()/tiny_claw`）下拼接。启动时 `SkillRegistry::new_with_persistence(path)` 读 JSON，之后每次 register/update/unregister 都写回。
- **不会热加载**：外部直接改 `skills.json` 在运行中无效，必须走 API 或重启。
- 5 个内置技能写死在 `skill_registry.rs`：`file_ops`、`code_analysis`、`system_ops`、`web_search`、`diff_compare`。它们不持久化到 JSON；删除被拒绝；更新的内置技能重启后回到内置版本。
- 自定义技能文件里若出现内置同名条目，加载时跳过并告警。

## 4. 注入系统提示词

`src/gateway/messages.rs::generate_context_prompt()` 对每个**该会话 active** 的技能拼：

```text
## Active Skills

The following skills are available for this conversation:

### <name>
<description>

Instructions: <instructions>
Tools: <tool_names 逗号拼接>

Available Task Templates:
- **<template.name>**: <template.description>
  Tools needed: ...
  Example: ...
```

`src/agent/client.rs` 把这段接到基础 system prompt 后面（`format!("{}\n\n{}", base_system, skills)`）。**没启用的技能完全不进提示词**——安装后别忘启用。

## 5. 本机工具名（`src/agent/tools.rs`）

```text
exec, read_file, write_file, list_dir, http_request, web_search, glob, grep,
sed_file, which, mkdir, stat_file, find, tail, batch_execute, env, diff, cp,
mv, rm, cat, chmod, hash, tree, wc
```

`allowed-tools` 映射：`Read→read_file`、`Write→write_file`、`Edit→sed_file`、`Bash→exec`、`Glob→glob`、`Grep→grep`、`WebFetch→http_request`、`WebSearch→web_search`。工具名写错不会报错，只会失去提示作用；不影响实际可调用性。

## 6. 审批与 workspace 的真实规则（`src/agent/client.rs`）

- 只读工具（`read_file/list_dir/glob/grep/stat_file/find/tail/cat/tree/which/env/diff/hash/wc/web_search`）自动放行。
- 写工具目标路径在配置 workspace 内自动放行；workspace 外弹审批。
- `exec` 中安全的只读/归档命令已加入白名单，自动放行：按 `|`/`&&`/`||` 拆分，每段必须是白名单命令（`cat/ls/head/tail/less/more/sed/awk/grep/egrep/fgrep/wc/stat/file/du/df/find/which/whereis/type/pwd/echo/printf/sort/uniq/cut/tr/diff/cmp/strings/xxd/od/readlink/realpath/basename/dirname/date/id/whoami/uname/hostname/env/printenv/tree/sha256sum/sha1sum/md5sum`），或 `unzip -l/-Z/-z/-p`、`zip -l`、`gzip -l`、`gunzip -l`、`tar` 仅 `-t` 列表模式；任何 `$()`/反引号/`${}`/重定向/引号/转义/分号/后台符一律拒绝。`sed -i`、tar 的 `x/c/r/u`、unzip 解压等写操作仍弹审批。其余 exec 弹审批卡；workspace 只是 exec 的 cwd，**不是沙箱**。
- 不要因为技能里写了 `tool_names` 就以为限制了权限——它只是提示。

## 7. 排障速查

| 现象 | 原因 / 处理 |
|---|---|
| 装完没反应 | 没在目标会话启用；设 `enabled_by_default` 或 PUT `/api/sessions/{id}/skills/{name}` |
| POST 409 | 同名已存在；改 PUT 更新 |
| 提示词太长/跑偏 | 关掉不需要的技能（DELETE 会话技能）；`instructions` 精简，细节搬 references |
| 正文相对路径失效 | TinyClaw 不解析相对路径，必须写绝对路径 |
| 让 Agent 自己装总失败 | 直接调 API；自然语言安装会进入 exec 探查循环 |
| 改了 skills.json 没变化 | 无热加载，走 API 或重启 |
| 内置技能改了又变回去 | 内置版本启动时覆盖，别改内置技能 |

## 8. 安装脚本的文件落点（skill-creator 约定）

`scripts/install_skill.py` 安装时：
- 目标目录 = `<agent.workspace>/skills/<name>`（从 `GET /api/config` 读 `agent.workspace`，或 `--workspace-skills` 覆盖）。TinyClaw 运行时**不扫描**该目录，它只是稳定存放 SKILL.md + scripts/references/assets/data + 配置 + 客户端脚本 + 小依赖库的地方。
- 注册表 `instructions` 开头注入 `SKILL_DIR=<目标绝对路径>`、`WORKSPACE_SKILLS=<...>`；正文相对路径被改写为绝对路径。所以技能无论在哪里被加载，资源路径都指向工作区副本。
- `--deps-keep-source`：大的 `node_modules/site-packages/venv/.venv` 不复制，注入 `DEPS_<NAME>=<源绝对路径>`，正文用 `$DEPS_*` 引用。
- 省 context：细文档放 `references/`，只在 SKILL.md（即 instructions）里写「需要时读 `$SKILL_DIR/references/xxx.md`」。

