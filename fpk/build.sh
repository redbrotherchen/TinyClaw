#!/usr/bin/env bash
# Package TinyClaw into a signed fnOS .fpk.
# Mirrors the proven zeroclaw-fnos build workflow (fnpack project layout).
#
# Usage:
#   ./build.sh x86 [version]   # x86_64 package (default 15.3.0-1)
#   ./build.sh arm [version]   # aarch64 package
#
# Binaries are prebuilt musl static ones from ../../build-binaries:
#   tiny_claw_x86_64_musl / tiny_claw_aarch64_musl
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$(pwd)"

ARCH="${1:-}"
VERSION="${2:-15.3.0-1}"
WORKSPACE="$(cd ../.. && pwd)"
FNPACK_BIN="${FNPACK:-/usr/local/bin/fnpack}"
FNPACK_HOME="${FNPACK_HOME:-${WORKSPACE}/.fnpack-home}"
BIN_DIR="${WORKSPACE}/build-binaries"

log() { printf '\033[1;32m[build]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; exit 1; }

[ -x "$FNPACK_BIN" ] || die "fnpack 不存在: $FNPACK_BIN"
[ -d "$FNPACK_HOME" ] || die "证书 HOME 不存在: $FNPACK_HOME"

case "$ARCH" in
    x86) BIN_SRC="${BIN_DIR}/tiny_claw_x86_64_musl"; PLAT="x86_64" ;;
    arm) BIN_SRC="${BIN_DIR}/tiny_claw_aarch64_musl"; PLAT="aarch64" ;;
    *) die "用法: $0 <x86|arm> [version]" ;;
esac
[ -f "$BIN_SRC" ] || die "二进制不存在: $BIN_SRC"

PROJ="${ROOT}/project"
DIST="${ROOT}/dist"
mkdir -p "$DIST"

# 1) install the right architecture binary directly into app/server (no tarball)
cp "$BIN_SRC" "${PROJ}/app/server/tiny_claw"
chmod 755 "${PROJ}/app/server/tiny_claw"

# 2) render manifest (checksum placeholder; fnpack recomputes)
sed -e "s/__ARCH__/${ARCH}/" \
    -e "s/__VERSION__/${VERSION}/g" \
    -e "s/__CHECKSUM__/00000000000000000000000000000000/" \
    "${ROOT}/manifest.template" > "${PROJ}/manifest"

# 3) normalize permissions (fnpack expects regular files 644 / scripts+bin 755 / dirs 755)
find "$PROJ" -type d -exec chmod 755 {} \; 2>/dev/null || true
find "$PROJ" -type f -exec chmod 644 {} \; 2>/dev/null || true
chmod 755 "${PROJ}/app/server/tiny_claw" 2>/dev/null || true
chmod 755 "${PROJ}/cmd/"* 2>/dev/null || true

# 4) sign & build
log "fnpack 签名打包 (${ARCH}, ${VERSION}) ..."
( cd "$PROJ" && HOME="$FNPACK_HOME" "$FNPACK_BIN" build >/dev/null ) \
    || die "fnpack build 失败（检查证书: HOME=$FNPACK_HOME fnpack cert status）"

OUT="${DIST}/tinyclaw_${VERSION}_${ARCH}.fpk"
cp "${PROJ}/tinyclaw.fpk" "$OUT"
log "完成: ${OUT} ($(du -h "$OUT" | cut -f1))"
sha256sum "$OUT" | awk '{print "SHA256: "$1}'
