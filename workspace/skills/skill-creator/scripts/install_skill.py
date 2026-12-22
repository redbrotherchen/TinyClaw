#!/usr/bin/env python3
"""Install a ClawHub-style skill directory into TinyClaw.

Two things happen:
  1. The package (SKILL.md, README*, scripts/, references/, assets/, config,
     client scripts, small dependency libs) is copied to the workspace skills
     dir: <workspace>/skills/<skill-name>/  (default: auto-detected from
     /api/config, fallback <workspace>/skills).
  2. A flattened SkillInfo is POSTed/PUT to /api/skills. `instructions` gets a
     leading `SKILL_DIR=<abs path>` block so relative paths resolve, and all
     relative references in the body are rewritten to absolute paths.

Large dependency trees (python site-packages, node_modules, venv, etc.) can be
left at their source path and referenced via variables by passing
--deps-keep-source (directories matching the patterns are NOT copied; a
`DEPS_*` variable pointing to the source path is injected into instructions).

Usage:
  python3 install_skill.py SKILL_DIR [--source-dir DIR] [--api-base URL]
          [--workspace-skills DIR] [--tool-names a,b] [--tags a,b]
          [--templates JSON] [--enabled-by-default] [--session-id ID]
          [--deps-keep-source] [--dry-run]
"""
import argparse
import json
import os
import re
import shutil
import sys
import urllib.error
import urllib.request

DEFAULT_API = "http://172.16.130.54:18801"
# Fallback: workspace/skills relative to this script (.../skills/skill-creator/scripts/).
DEFAULT_WS_SKILLS = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BUILTINS = {"file_ops", "code_analysis", "system_ops", "web_search", "diff_compare"}
# Large deps: keep at source when --deps-keep-source; always skip backups/cache.
LARGE_DEPS = re.compile(r"(^|/)(node_modules|site-packages|dist-packages|\.venv|venv|__pycache__|\.git)(/|$)", re.I)
SKIP_PAT = re.compile(r"(\.bak(\.\d+)?$|\.bak\d+$|\.pyc$|\.DS_Store$)", re.I)


def api_request(base, method, path, data=None, timeout=15):
    url = base.rstrip("/") + path
    req = urllib.request.Request(
        url,
        data=None if data is None else json.dumps(data).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method=method,
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", "replace")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", "replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw}
        return e.code, parsed
    except Exception as e:
        return 0, {"error": str(e)}


def detect_workspace_skills(base):
    status, cfg = api_request(base, "GET", "/api/config")
    if status == 200:
        ws = (cfg.get("agent") or {}).get("workspace")
        if ws:
            return os.path.join(ws, "skills")
    return DEFAULT_WS_SKILLS


def parse_skill_md(path):
    with open(path, "r", encoding="utf-8") as f:
        text = f.read()
    if not text.startswith("---"):
        raise ValueError("SKILL.md must start with YAML frontmatter '---'")
    m = re.match(r"^---\s*\n(.*?)\n---\s*\n?(.*)$", text, re.S)
    if not m:
        raise ValueError("Malformed frontmatter; expected closing '---'")
    fm, body = m.group(1), m.group(2).strip()

    def field(key):
        mm = re.search(r"^%s:\s*(.+?)\s*$" % re.escape(key), fm, re.M)
        if not mm:
            return ""
        val = mm.group(1).strip()
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ("'", '"'):
            val = val[1:-1]
        return val.strip()

    name, desc = field("name"), field("description")
    if not name or not desc:
        raise ValueError("frontmatter must contain non-empty name and description")
    if not re.match(r"^[a-z0-9][a-z0-9-]{0,63}$", name):
        raise ValueError("name must be lowercase letters/digits/hyphens, <=64 chars: %r" % name)
    return name, desc, body, fm


def rewrite_paths(body, skill_dir, deps_map):
    """Rewrite relative path references in instructions to absolute paths."""
    out = body
    prefix = r"(?:scripts|references|assets|data|config)/[^`\s\"')]+"
    # Markdown links: [text](scripts/x.py) -> absolute (skip http(s)/anchor/absolute)
    out = re.sub(r"\]\((?!https?://|#|/)([^)]+)\)",
                 lambda m: "](" + os.path.join(skill_dir, m.group(1)) + ")", out)
    # Backtick / single-quoted paths starting with a known resource dir
    out = re.sub(r"`(" + prefix + r")`",
                 lambda m: "`" + os.path.join(skill_dir, m.group(1)) + "`", out)
    out = re.sub(r"'(" + prefix + r")'",
                 lambda m: "'" + os.path.join(skill_dir, m.group(1)) + "'", out)
    # "见 xxx.md" style
    out = re.sub(r"(见\s+)([A-Za-z0-9_./-]+\.md)",
                 lambda m: m.group(1) + os.path.join(skill_dir, m.group(2)), out)
    return out

def copy_package(src, dst, deps_keep_source, deps_map):
    """Copy package files to dst. Return (copied_count, kept_deps)."""
    copied, kept = 0, []
    src_abs, dst_abs = os.path.realpath(src), os.path.realpath(dst)
    if src_abs == dst_abs:
        # Already installed in place: nothing to copy.
        return 0, kept
    if not os.path.isdir(dst):
        os.makedirs(dst, exist_ok=True)
    for root, dirs, files in os.walk(src):
        rel_root = os.path.relpath(root, src)
        # Collect large deps BEFORE pruning them out of the walk.
        for d in list(dirs):
            if deps_keep_source and LARGE_DEPS.search("/" + d):
                full_rel = os.path.normpath(os.path.join(rel_root, d))
                env = "DEPS_" + re.sub(r"[^A-Z0-9]", "_", d.upper())
                deps_map[env] = os.path.join(os.path.abspath(src), full_rel)
                kept.append((full_rel, deps_map[env]))
                dirs.remove(d)
        dirs[:] = [d for d in dirs if d != ".git" and not LARGE_DEPS.search("/" + d)]
        for fn in files:
            if SKIP_PAT.search(fn):
                continue
            s = os.path.join(root, fn)
            d = os.path.join(dst, rel_root, fn)
            os.makedirs(os.path.dirname(d), exist_ok=True)
            shutil.copy2(s, d)
            copied += 1
    return copied, kept

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("skill_dir", help="Source directory containing SKILL.md")
    ap.add_argument("--source-dir", default="", help="Override package root (default: skill_dir)")
    ap.add_argument("--api-base", default=DEFAULT_API)
    ap.add_argument("--workspace-skills", default="", help="Override workspace skills dir")
    ap.add_argument("--tool-names", default="")
    ap.add_argument("--tags", default="")
    ap.add_argument("--templates", default="", help="JSON file containing templates array")
    ap.add_argument("--enabled-by-default", action="store_true")
    ap.add_argument("--session-id", default="", help="Also enable skill in this session")
    ap.add_argument("--deps-keep-source", action="store_true",
                    help="Leave large dependency dirs at source; inject DEPS_* path variables")
    ap.add_argument("--dry-run", action="store_true", help="Print plan/payload; no copy or network")
    args = ap.parse_args()

    src = os.path.abspath(args.source_dir or args.skill_dir)
    skill_md = os.path.join(src, "SKILL.md")
    if not os.path.isfile(skill_md):
        ap.error("SKILL.md not found: %s" % skill_md)
    name, desc, body, fm = parse_skill_md(skill_md)
    if name in BUILTINS:
        ap.error("refusing to overwrite built-in skill %r" % name)

    ws_skills = os.path.abspath(args.workspace_skills or detect_workspace_skills(args.api_base))
    dst = os.path.join(ws_skills, name)
    deps_map = {}

    templates = []
    if args.templates:
        with open(args.templates, "r", encoding="utf-8") as f:
            templates = json.load(f)
        if not isinstance(templates, list):
            ap.error("templates JSON must be an array")

    # Pre-compute kept deps so dry-run and real install share the same header.
    if args.deps_keep_source:
        for root, dirs, files in os.walk(src):
            for d in list(dirs):
                if LARGE_DEPS.search("/" + d):
                    full_rel = os.path.normpath(os.path.join(os.path.relpath(root, src), d))
                    env = "DEPS_" + re.sub(r"[^A-Z0-9]", "_", d.upper())
                    deps_map[env] = os.path.join(src, full_rel)

    # Build instructions with a leading variable block + rewritten paths.
    var_lines = [
        "# Skill environment (injected by skill-creator)",
        "SKILL_DIR=%s" % dst,
        "WORKSPACE_SKILLS=%s" % ws_skills,
    ]
    if not args.deps_keep_source:
        var_lines.append("# 包内 scripts/references/assets/data 均已复制到 SKILL_DIR；大依赖未保留源路径。")
    for env, path in deps_map.items():
        var_lines.append("%s=%s" % (env, path))
    if args.deps_keep_source:
        var_lines.append("# 大依赖（node_modules/site-packages/venv 等）保留源路径；用 $DEPS_* 变量引用。")
    header = "\n".join(var_lines) + "\n\n"
    instructions = header + rewrite_paths(body, dst, deps_map)

    payload = {
        "name": name,
        "description": desc,
        "instructions": instructions,
        "tool_names": [x.strip() for x in args.tool_names.split(",") if x.strip()],
        "enabled_by_default": args.enabled_by_default,
        "tags": [x.strip() for x in args.tags.split(",") if x.strip()],
        "templates": templates,
    }

    if args.dry_run:
        plan = {"source": src, "destination": dst, "workspace_skills": ws_skills,
                "files_to_copy": [], "deps_keep_source": args.deps_keep_source,
                "deps_kept_at_source": []}
        for root, dirs, files in os.walk(src):
            rel_root = os.path.relpath(root, src)
            for d in list(dirs):
                if args.deps_keep_source and LARGE_DEPS.search("/" + d):
                    full_rel = os.path.normpath(os.path.join(rel_root, d))
                    env = "DEPS_" + re.sub(r"[^A-Z0-9]", "_", d.upper())
                    plan["deps_kept_at_source"].append({"path": os.path.join(os.path.abspath(src), full_rel),
                                                         "variable": env})
            dirs[:] = [d for d in dirs if not LARGE_DEPS.search("/" + d) and d != ".git"]
            for fn in files:
                if not SKIP_PAT.search(fn):
                    plan["files_to_copy"].append(os.path.join(rel_root, fn))
        print(json.dumps({"plan": plan, "payload": payload}, ensure_ascii=False, indent=2))
        return 0

    copied, kept = copy_package(src, dst, args.deps_keep_source, deps_map)
    # Rebuild header now that deps_map is populated.
    var_lines = [
        "# Skill environment (injected by skill-creator)",
        "SKILL_DIR=%s" % dst,
        "WORKSPACE_SKILLS=%s" % ws_skills,
    ]
    for env, path in deps_map.items():
        var_lines.append("%s=%s" % (env, path))
    if args.deps_keep_source and kept:
        var_lines.append("# 大依赖保留源路径（未复制）：" + ", ".join(k for k, _ in kept))
        var_lines.append("# 用 $DEPS_* 变量引用，例如 NODE_PATH=$DEPS_NODE_MODULES。")
    instructions = "\n".join(var_lines) + "\n\n" + rewrite_paths(body, dst, deps_map)
    payload["instructions"] = instructions

    status, existing = api_request(args.api_base, "GET", "/api/skills/%s" % name)
    if status == 200:
        method, path, action = "PUT", "/api/skills/%s" % name, "update"
    elif status == 404:
        method, path, action = "POST", "/api/skills", "create"
    else:
        print("GET existing skill failed: %s %s" % (status, existing), file=sys.stderr)
        return 1
    status, res = api_request(args.api_base, method, path, payload)
    if status not in (200, 201):
        print("%s failed: %s %s" % (action, status, res), file=sys.stderr)
        return 1
    print("%s ok: %s (copied %d files to %s)" % (action, name, copied, dst))
    if kept:
        print("kept deps at source: %s" % ", ".join(k for k, _ in kept))

    if args.session_id:
        status, res = api_request(args.api_base, "PUT",
                                  "/api/sessions/%s/skills/%s" % (args.session_id, name))
        if status != 200:
            print("enable in session failed: %s %s" % (status, res), file=sys.stderr)
            return 1
        print("enabled in session %s" % args.session_id)
    return 0


if __name__ == "__main__":
    sys.exit(main())
