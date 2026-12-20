#!/usr/bin/env bash
# 在 Linux / WSL2 Ubuntu 下本地重编 arm64-v8a libmpv.so（含省电改造后的 third_party/mpv-interp）。
# 钉死与 .github/workflows/libmpv-android.yml 完全一致的上游提交，编完自动校验符号并同步到仓库目录。
#
# 用法（在 WSL2 Ubuntu 中进入仓库根目录）：
#   bash scripts/build-libmpv-android-arm64.sh
# 完成后回到 Windows 运行：
#   powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target android-apk
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="${LP_MPV_WORK:-$HOME/linplayer-libmpv-build}"

MPV_ANDROID_REF="276dad8e07a34bf1b22b1cfb257f2d24ba659c7d"
MPV_REF="e167836802da6d5a4301bd4c4eeb3c5c3c17ccb8"
LIBASS_REF="b2fe9d8770678a7b5271387d38c20657ebf3429a"
LIBPLACEBO_REF="3330a515d62139259c26239014f286e233bd3a5c"
DAV1D_REF="362bc1138228390a0a521ecf3af18b23c6afeb9e"

echo "== 工作目录: $WORK =="
mkdir -p "$WORK"
cd "$WORK"

if [ ! -d mpva ]; then
  git clone https://github.com/mpv-android/mpv-android mpva
fi
git -C mpva fetch --depth=1 origin "$MPV_ANDROID_REF" || true
git -C mpva checkout -q "$MPV_ANDROID_REF"

cd mpva/buildscripts
mkdir -p deps

pin() {
  local url="$1" dir="$2" ref="$3"
  if [ ! -d "deps/$dir/.git" ]; then
    git clone --recursive "$url" "deps/$dir"
  fi
  git -C "deps/$dir" checkout -q "$ref"
  git -C "deps/$dir" submodule update --init --recursive
}

pin https://github.com/mpv-player/mpv mpv "$MPV_REF"
pin https://github.com/libass/libass libass "$LIBASS_REF"
pin https://github.com/haasn/libplacebo libplacebo "$LIBPLACEBO_REF"
pin https://github.com/videolan/dav1d dav1d "$DAV1D_REF"

echo "== 注入 third_party/mpv-interp 补帧滤镜（含懒上传与功耗封顶）=="
bash "$ROOT/third_party/mpv-interp/apply-to-mpv.sh" deps/mpv

if [ ! -d sdk ]; then
  IN_CI=1 WGET="wget --progress=dot:giga" ./include/download-sdk.sh
fi
IN_CI=1 WGET="wget --progress=dot:giga" ./include/download-deps.sh

echo "== 编译 arm64-v8a 依赖与 libmpv.so =="
./buildall.sh --only-deps mpv --arch arm64
./buildall.sh -n mpv --arch arm64 || { tail -n 80 deps/mpv/_build_arm64/meson-logs/meson-log.txt; exit 1; }

NDK="$(echo "$PWD"/sdk/android-ndk-*)"
TC="$(echo "$NDK"/toolchains/llvm/prebuilt/*)"
NM="$TC/bin/llvm-nm"
RE="$TC/bin/llvm-readelf"

OUT="$WORK/out/arm64-v8a"
rm -rf "$OUT"
mkdir -p "$OUT"
cp -L prefix/arm64/lib/libmpv.so prefix/arm64/lib/libav*.so prefix/arm64/lib/libsw*.so "$OUT/"

"$RE" -d "$OUT"/*.so > "$WORK/needed.txt"
if grep -q "libc++_shared.so" "$WORK/needed.txt"; then
  cp "$TC/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" "$OUT/"
fi

"$NM" -D --defined-only "$OUT/libmpv.so" > "$WORK/syms-mpv.txt"
"$NM" -D --defined-only "$OUT/libavcodec.so" > "$WORK/syms-avcodec.txt"
for sym in mpv_create mpv_render_context_create ass_library_init ass_render_frame ass_process_codec_private ass_set_fonts_dir; do
  grep -qw "$sym" "$WORK/syms-mpv.txt" || { echo "!! arm64-v8a libmpv.so 缺导出符号 $sym"; exit 1; }
done
grep -qw av_jni_set_java_vm "$WORK/syms-avcodec.txt" || { echo "!! arm64-v8a libavcodec.so 缺 av_jni_set_java_vm"; exit 1; }
grep -aq "lpinterp" "$OUT/libmpv.so" || { echo "!! arm64-v8a libmpv.so 未包含 lpinterp 滤镜"; exit 1; }
grep -aq "LPI_ECO" "$OUT/libmpv.so" || { echo "!! arm64-v8a libmpv.so 未包含新版 LPI_ECO 支持"; exit 1; }

cp -r prefix/arm64/include/mpv "$OUT/include-mpv"

DEST_TP="$ROOT/third_party/libmpv/android/arm64-v8a"
DEST_JNILIBS="$ROOT/apps/android/shared/src/main/jniLibs/arm64-v8a"
mkdir -p "$DEST_TP" "$DEST_JNILIBS"
rm -f "$DEST_TP"/*.so
cp -f "$OUT"/*.so "$DEST_TP/"
rm -rf "$DEST_TP/include-mpv"
cp -r "$OUT/include-mpv" "$DEST_TP/"
echo "local-eco-$(date +%Y%m%d%H%M)" > "$DEST_TP/.tag"

find "$DEST_JNILIBS" -maxdepth 1 -name '*.so' ! -name 'liblpcore.so' -delete
cp -f "$OUT"/*.so "$DEST_JNILIBS/"

echo "== 完成：已同步新版 arm64-v8a libmpv.so 到 $DEST_TP 与 $DEST_JNILIBS =="
ls -lh "$DEST_JNILIBS"/*.so
