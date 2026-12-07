#!/usr/bin/env bash
set -eu

VERSION=2026.23.1
PIN=v2026.23.1
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
REPO_ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
CACHE_DIR=${M2_SHADER_TOOLCHAIN_CACHE:-$REPO_ROOT/target/shader-toolchain}
INSTALL_DIR="$CACHE_DIR/slang-$VERSION"
CHECK=0
FORCE=0
for arg in "$@"; do
    case "$arg" in
        --check) CHECK=1 ;;
        --force) FORCE=1 ;;
        *) echo "usage: $0 [--check] [--force]" >&2; exit 2 ;;
    esac
done

os=$(uname -s)
machine=$(uname -m)
case "$machine" in
    x86_64|amd64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) echo "shader-toolchain: 不支持的架构 $machine" >&2; exit 2 ;;
esac
case "$os" in
    Darwin) host="macos-$arch"; slangc_rel="bin/slangc"; kind=zip ;;
    Linux) host="linux-$arch"; slangc_rel="bin/slangc"; kind=tar.gz ;;
    *) echo "shader-toolchain: 不支持的 OS $os" >&2; exit 2 ;;
esac

case "$host" in
    macos-x86_64) asset=slang-2026.23.1-macos-x86_64.zip; archive_sha=ec73be75a4614d205aa5bb560cbf3d6b3e7bb6fe4e53e068ffa08248192a2c5f; slangc_sha=e7361a14a240653f2432387ba42e1403a498f17c7cda3edd702adb365432b57a ;;
    macos-aarch64) asset=slang-2026.23.1-macos-aarch64.zip; archive_sha=ECEB103A4529412E15AC6ED4AA1C1134F925E3E185A41A6E9D420E1197096E9C; slangc_sha=29867A73827179F98070441C1938B1E618CFAC0FFAD2E7D0F1EFC3F238903444 ;;
    linux-x86_64) asset=slang-2026.23.1-linux-x86_64-glibc-2.27.tar.gz; archive_sha=eb0745c582337c4b3cfff79cde7890e0f37db5c98842a50f801e518d62a553ae; slangc_sha=9ccb3a17511a451ca790ccce365fbc4a661d6342491c9b7596767c5d169c2387 ;;
    linux-aarch64) asset=slang-2026.23.1-linux-aarch64-glibc-2.28.tar.gz; archive_sha=49FE1DA81FF0B18050644C0CF353150ED5CDD7403C047A22B59F3F54B950A547; slangc_sha=6CDAA01B9FA07E8409C0FA710DA786F506E337AFA868E4170277EA5A02971034 ;;
    *) echo "shader-toolchain: 不支持的宿主 $host" >&2; exit 2 ;;
esac
URL="https://github.com/shader-slang/slang/releases/download/$PIN/$asset"
SLANGC="$INSTALL_DIR/$slangc_rel"

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

if [ -f "$SLANGC" ] && [ "$FORCE" -eq 0 ]; then
    actual=$(hash_file "$SLANGC" | tr 'A-F' 'a-f')
    if [ "$actual" = "$(printf '%s' "$slangc_sha" | tr 'A-F' 'a-f')" ]; then
        if [ "$CHECK" -eq 1 ]; then echo "PASS shader-toolchain $host $SLANGC"; else echo "$SLANGC"; fi
        exit 0
    fi
    echo "shader-toolchain: 已存在 slangc 的 sha256 不符（$SLANGC）；用 --force 重装" >&2
    exit 1
fi
if [ "$CHECK" -eq 1 ]; then
    echo "shader-toolchain: 未安装 pin slangc $PIN（$SLANGC）；先运行 tools/install-shader-toolchain.sh" >&2
    exit 1
fi

work="$CACHE_DIR/downloads"
mkdir -p "$work"
archive="$work/$asset"
if [ ! -f "$archive" ] || [ "$FORCE" -eq 1 ]; then
    echo "downloading $URL"
    curl -fL --retry 3 --connect-timeout 20 -o "$archive" "$URL" || { echo "shader-toolchain: 下载失败" >&2; exit 2; }
fi
archive_actual=$(hash_file "$archive" | tr 'A-F' 'a-f')
if [ "$archive_actual" != "$(printf '%s' "$archive_sha" | tr 'A-F' 'a-f')" ]; then
    rm -f "$archive"
    echo "shader-toolchain: archive sha256 不符（期望 $archive_sha，实际 $archive_actual）；已删除以便重试" >&2
    exit 3
fi

extract="$CACHE_DIR/extract-$VERSION"
rm -rf "$extract"
mkdir -p "$extract"
if [ "$kind" = zip ]; then
    unzip -q "$archive" -d "$extract" || { echo "shader-toolchain: unzip 失败" >&2; exit 4; }
else
    tar -xzf "$archive" -C "$extract" || { echo "shader-toolchain: tar 解包失败" >&2; exit 4; }
fi
found=$(find "$extract" -type f -name "$(basename "$slangc_rel")" | head -1)
[ -n "$found" ] || { echo "shader-toolchain: 解包后找不到 slangc" >&2; exit 4; }
found_actual=$(hash_file "$found" | tr 'A-F' 'a-f')
if [ "$found_actual" != "$(printf '%s' "$slangc_sha" | tr 'A-F' 'a-f')" ]; then
    echo "shader-toolchain: slangc sha256 不符（期望 $slangc_sha，实际 $found_actual）" >&2
    exit 3
fi
root=$(dirname "$(dirname "$found")")
rm -rf "$INSTALL_DIR"
mkdir -p "$INSTALL_DIR"
cp -R "$root"/. "$INSTALL_DIR"/
chmod +x "$SLANGC" 2>/dev/null || true
rm -rf "$extract"
[ -x "$SLANGC" ] || { echo "shader-toolchain: 安装失败，缺少 $SLANGC" >&2; exit 4; }
echo "$SLANGC"
