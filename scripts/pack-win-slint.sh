#!/usr/bin/env bash
# 出纯 Rust 进程内核心 + Slint Windows 绿色包。
#
# 「绿色」= 解压即用、数据全在 exe 同级 userdata/、无需 lpcore.dll 或外部运行时。
# 产物: AsukaCine.exe + libmpv-2.dll
#
#   bash scripts/pack-win-slint.sh [输出目录]
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/build/pack-slint}"
APP="$ROOT/apps/windows-slint"
STAGE="$OUT/LinPlayer"

BASE_VER="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/apps/windows-slint/Cargo.toml" | head -n 1)"
export LP_VERSION="${LP_VERSION:-${BASE_VER:-2.2.2}-dev}"
echo "版本: $LP_VERSION"

rm -rf "$STAGE"
mkdir -p "$STAGE"

echo "== 1/2 编纯 Rust + Slint 一体化外壳(Release) =="
( cd "$APP" && cargo build --release )
cp -f "$APP/target/release/linplayer-win.exe" "$STAGE/AsukaCine.exe"
if [ -f "$ROOT/third_party/libmpv/libmpv-2.dll" ]; then
  cp -f "$ROOT/third_party/libmpv/libmpv-2.dll" "$STAGE/libmpv-2.dll"
fi
if [ -f "$ROOT/third_party/vs-frayxel/out/vsfrayxel.dll" ] && [ -f "$ROOT/third_party/vs-frayxel/sdk/bin/x64/frayxel_gpu.dll" ]; then
  mkdir -p "$STAGE/vs-plugins"
  cp -f "$ROOT/third_party/vs-frayxel/out/vsfrayxel.dll" "$STAGE/vs-plugins/vsfrayxel.dll"
  cp -f "$ROOT/third_party/vs-frayxel/sdk/bin/x64/frayxel_gpu.dll" "$STAGE/vs-plugins/frayxel_gpu.dll"
fi

echo "== 2/2 打包 =="
rm -rf "$STAGE/userdata"
ZIP="$OUT/AsukaCine-Windows-v$LP_VERSION.zip"
rm -f "$ZIP"
powershell -NoProfile -Command \
  "Compress-Archive -Path '$(cygpath -w "$STAGE")' -DestinationPath '$(cygpath -w "$ZIP")' -CompressionLevel Optimal"

echo
echo "产物: $ZIP  ($(du -m "$ZIP" | cut -f1) MB)"
echo "目录: $STAGE"
ls -lh "$STAGE"
