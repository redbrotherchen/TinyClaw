# ClawHub / Agent Skills 包规范与适配参考

## 1. 包结构

```text
skill-name/
├── SKILL.md              # 必需
├── scripts/              # 可选：可执行脚本（Python/Bash/Node...）
├── references/           # 可选：按需加载的文档
└── assets/               # 可选：模板/图片/字体等输出用文件
```

- 目录名 = 技能名：小写字母、数字、连字符，≤64 字符。
- **纯数字名必须加引号**：`name: "12306"`，否则 YAML 解析成整数，被加载器跳过。
- 只放技能必需文件；不要 README.md / INSTALLATION_GUIDE.md / CHANGELOG.md 等面向人的辅助文档。

## 2. frontmatter（YAML）

最小集：

```yaml
---
name: my-skill
description: 做什么 + 什么时候用（触发条件写这里，不要写正文）。
---
```

ClawHub/WorkBuddy 常见扩展字段（可保留作交换，TinyClaw 注册表不存）：

```yaml
version: 1.0.0
display_name: "中文名"
description_zh: "..."
description_en: "..."
visibility: public
metadata:
  tags: [tag1, tag2]
  category: tools
allowed-tools: Read, Write, Bash, WebSearch
compatibility: "Agent Skills（WorkBuddy / Claude Code 通用）"
```

规则：TinyClaw 只读取 `name` + `description`；其余字段在安装时丢弃，重要信息要挪进正文。

## 3. description 的写法

`description` 是触发的唯一依据（元数据常驻上下文，正文触发后才加载）。要同时写「能力」和「场景/触发词」：

```yaml
description: "用 gh CLI 管理 GitHub Issues、PR、CI 与本机认证。涉及 gh、GitHub、issue、PR、提交 issue 时使用。"
```

中英文触发词都写，避免用户换语言就不触发。不要写「## When to use」章节在正文里——那时已经触发了。

## 4. 正文写法

- 祈使句 / 不定式；默认模型已经很聪明，只写它不知道的专有信息。
- 目标 <500 行；渐进披露：核心流程留正文，变体细节拆到 `references/xxx.md`，正文明确链接并说明何时读；引用一层深，长文件（>100 行）开头给目录。
- `scripts/` 里的脚本要真跑过；`assets/` 用于输出，不进上下文。
- 常用多步流程可写成 TinyClaw `templates[]`（运行时会注入模板名/描述/工具/示例）。

## 5. 从 ClawHub / zip 获取技能

- 网站：clawhub.ai（打包技能市场）。CLI 常见形式：`npx clawhub install <slug>`；本机若无 node/npx，用 `curl` 下载 zip 再 `unzip -d <dir>`。
- 解压后确认顶层有 `SKILL.md`；把目录放到稳定位置，例如：
  `/home/deepin/deepseek/workspace/.dsh/skills/<name>/`
- 本机已有的技能目录可直接参考：`/home/deepin/deepseek/workspace/.dsh/skills/`（12306、github、pt 等）。

## 6. 适配到 TinyClaw 的字段映射

| SKILL.md / 包 | TinyClaw API 字段 | 说明 |
|---|---|---|
| `name` | `name` | 小写+连字符；纯数字加引号 |
| `description` | `description` | 触发词放这里 |
| 正文（整篇 Markdown） | `instructions` | 唯一注入系统提示词的内容 |
| `allowed-tools` / 实际步骤 | `tool_names` | 换本机真实工具名，见 tinyclaw-api.md §5 |
| `metadata.tags` | `tags` | 字符串数组 |
| 常用多步流程 | `templates[]` | 可选 |
| — | `enabled_by_default` | 默认 false；true 会每个会话都注入 |
| `scripts/` `references/` `assets/` `data/` 配置/客户端脚本/小依赖库 | **不在注册表里** | 整包复制到 `<workspace>/skills/<name>/`，正文写 `$SKILL_DIR/...` |
| 大依赖（`node_modules`/`site-packages`/`venv`） | 不在注册表里 | `--deps-keep-source` 保留源路径，注入 `DEPS_*` 变量 |

**路径适配**：正文里的 `见 references/x.md` 必须改成 `见 /home/.../<skill>/references/x.md`；`python3 scripts/foo.py` 改成 `python3 /home/.../<skill>/scripts/foo.py`。写不清楚就让技能先把根目录变量写死：`根目录 <abs path>`。

## 7. 完整示例（本地技能 → TinyClaw 注册表）

源文件 `/home/deepin/deepseek/workspace/.dsh/skills/demo/SKILL.md`：

```markdown
---
name: demo
description: 演示技能；用户说"演示"/"demo"时使用。
version: 1.0.0
metadata:
  tags: [demo]
allowed-tools: Bash, Read
---

# Demo

根目录 /home/deepin/deepseek/workspace/.dsh/skills/demo

1. 运行 `python3 /home/deepin/deepseek/workspace/.dsh/skills/demo/scripts/hello.py`
2. 读 `references/notes.md` 获取规则（绝对路径：/home/.../demo/references/notes.md）
```

安装请求（用 install_skill.py 自动生成，或手写）：

```bash
curl -sS -X POST "$BASE/api/skills" -H 'Content-Type: application/json' -d '{
  "name": "demo",
  "description": "演示技能；用户说\"演示\"/\"demo\"时使用。",
  "instructions": "# Demo\n\n根目录 /home/.../demo\n\n1. 运行 ...\n2. 读 ...",
  "tool_names": ["exec", "read_file"],
  "enabled_by_default": false,
  "tags": ["demo"],
  "templates": []
}'
```

## 8. 校验清单

- [ ] `SKILL.md` 存在，frontmatter 只有 `---` 包裹的 YAML，`name`/`description` 齐全
- [ ] 名字小写+连字符、≤64；纯数字名有引号
- [ ] `description` 含「做什么 + 何时用」，中英文触发词
- [ ] 正文 <500 行，所有引用的文件真实存在，引用一层深
- [ ] `scripts/` 脚本已实际运行通过
- [ ] 没有 README/CHANGELOG 等辅助文档
- [ ] 适配后的 `instructions` 里所有路径都是绝对路径
- [ ] `tool_names` 用的是 TinyClaw 真实工具名
- [ ] 安装后 `GET /api/skills/{name}` 返回 200，并在目标会话启用验证

## 9. 安装后的目录布局（TinyClaw 工作区）

```
<agent.workspace>/skills/<name>/
├── SKILL.md          # 源文件（注册表 instructions 来自它）
├── README.md         # 若有，原样复制
├── scripts/          # 可执行脚本
├── references/       # 按需加载的文档
├── assets/           # 输出用模板/图片
├── data/             # 数据文件
├── config/           # 配置文件
└── <小依赖库目录>     # 如 py 单文件库、小 js 库
```

注册表的 `instructions` 前面会有：

```text
SKILL_DIR=<agent.workspace>/skills/<name>
WORKSPACE_SKILLS=<agent.workspace>/skills
# 大依赖保留源路径时：
DEPS_NODE_MODULES=/原始/source/path/node_modules
```

技能正文里引用资源一律用 `$SKILL_DIR/...`；大依赖用 `$DEPS_*`（如 `PYTHONPATH=$DEPS_SITE_PACKAGES python3 ...`）。
