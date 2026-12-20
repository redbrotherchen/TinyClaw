#!/usr/bin/env bash
# 用 Docker 在 Alpine/musl 环境里编译 TinyClaw 的 aarch64 静态二进制。
# 本机就是 linux/arm64，走「原生编译」即可，无需交叉编译器。
#
# 用法:
#   ./docker-musl-build.sh [镜像] [版本标签]
#   例:
#     ./docker-musl-build.sh                          # 默认 rust:1.90-alpine
#     ./docker-musl-build.sh rust:1.90-alpine v1
#
# 产物: ./build-binaries/tiny_claw_aarch64_musl
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$(pwd)"

IMAGE="${1:-rust:1.90-alpine}"
TAG="${2:-tinyclaw-musl-build}"

# 沙箱里 ~/.docker 只读；给 docker 一个可写的 config 目录，避免凭据助手报 D-Bus 错误
export DOCKER_CONFIG="${DOCKER_CONFIG:-$ROOT/.docker}"
mkdir -p "$DOCKER_CONFIG"
[ -f "$DOCKER_CONFIG/config.json" ] || printf '{"auths":{}}\n' > "$DOCKER_CONFIG/config.json"

CACHE_DIR="$ROOT/.build"
OUT_DIR="$ROOT/build-binaries"
mkdir -p "$CACHE_DIR/cargo-registry" "$CACHE_DIR/cargo-git" "$CACHE_DIR/target-musl" "$OUT_DIR"

log() { printf '\033[1;32m[build]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; exit 1; }

log "使用镜像: $IMAGE ($(docker image inspect --format '{{.Architecture}}/{{.Os}}' "$IMAGE" 2>/dev/null || echo '需拉取'))"
log "确认镜像（本地优先，缺失才拉取）..."
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  docker pull "$IMAGE" >/dev/null || die "镜像拉取失败: $IMAGE"
fi

CONTAINER="${TAG//[^a-zA-Z0-9_-]/_}"
log "编译 aarch64-unknown-linux-musl 静态二进制（首次约 5-15 分钟）..."
log "构建容器: $CONTAINER（不用 --rm，编译结束后停止即可）"
if docker ps -a --format '{{.Names}}' | grep -qx "$CONTAINER"; then
  log "清理同名旧容器 $CONTAINER ..."
  docker stop "$CONTAINER" >/dev/null 2>&1 || true
  docker rm "$CONTAINER" >/dev/null 2>&1 || true
fi
docker run -d --name "$CONTAINER" \
  -v "$ROOT":/src -w /src \
  -v "$CACHE_DIR/cargo-registry":/usr/local/cargo/registry \
  -v "$CACHE_DIR/cargo-git":/usr/local/cargo/git \
  -v "$CACHE_DIR/target-musl":/src/target \
  -e RUSTFLAGS='-C target-feature=+crt-static' \
  -e CARGO_NET_GIT_FETCH_WITH_CLI=true \
  "$IMAGE" \
  sh -c 'set -e
    # dl-cdn.alpinelinux.org 在本机被拦，换阿里云镜像
    sed -i "s#https://dl-cdn.alpinelinux.org/alpine#https://mirrors.aliyun.com/alpine#" /etc/apk/repositories
    # 装 musl C 工具链（rusqlite bundled 静态链接要有 crti.o / cc）
    apk add --no-cache build-base musl-dev >/dev/null
    # crates.io 直连在本机容器内会超时，用 rsproxy 稀疏镜像
    mkdir -p /usr/local/cargo
    cat > /usr/local/cargo/config.toml <<CFG
[source.crates-io]
replace-with = "rsproxy-sparse"
[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
CFG
    rustc --version
    cargo build --release --locked --target aarch64-unknown-linux-musl'
BUILD_RC=0
log "等待构建容器 $CONTAINER 完成 ..."
docker wait "$CONTAINER" >/dev/null || BUILD_RC=1
docker logs "$CONTAINER" 2>&1 | tail -30
log "停止构建容器 $CONTAINER（保留容器，不删除）..."
docker stop "$CONTAINER" >/dev/null 2>&1 || true
[ "$BUILD_RC" -eq 0 ] || die "构建容器退出码非 0，见上方日志"

BIN="$CACHE_DIR/target-musl/aarch64-unknown-linux-musl/release/tiny_claw"
[ -x "$BIN" ] || die "编译产物不存在: $BIN"
cp "$BIN" "$OUT_DIR/tiny_claw_aarch64_musl"
chmod 755 "$OUT_DIR/tiny_claw_aarch64_musl"

log "产物: $OUT_DIR/tiny_claw_aarch64_musl ($(du -h "$OUT_DIR/tiny_claw_aarch64_musl" | cut -f1))"
log "校验:"
file "$OUT_DIR/tiny_claw_aarch64_musl"
# file 输出里带 "statically linked" 是权威判据（ldd 文案随 locale 变化，不可靠）
if file "$OUT_DIR/tiny_claw_aarch64_musl" | grep -q 'statically linked'; then
  log "静态链接校验通过 ✅"
else
  die "不是静态可执行文件，请检查 RUSTFLAGS"
fi
log "完成。本地运行测试示例（无 --help，直接启动交互/TUI）："
log "  HOME=/tmp/tinyclaw-test TINYCLAW_HTTP_PORT=18899 $OUT_DIR/tiny_claw_aarch64_musl --chat"
log "  HOME=/tmp/tinyclaw-test $OUT_DIR/tiny_claw_aarch64_musl --tui"
