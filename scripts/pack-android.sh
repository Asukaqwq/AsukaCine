#!/usr/bin/env bash
# Android 纯 Rust 核心出包脚本。
#
#   bash scripts/pack-android.sh [abi ...]      # 默认 arm64-v8a
#   bash scripts/pack-android.sh tv             # TV 包 = armeabi-v7a
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-${LOCALAPPDATA:-}/Android/Sdk}}"
OUT="$ROOT/build/android"
ABIS=()
IS_TV=0
for a in "$@"; do
  if [ "$a" = tv ]; then ABIS+=(armeabi-v7a); IS_TV=1; else ABIS+=("$a"); fi
done
[ ${#ABIS[@]} -eq 0 ] && ABIS=(arm64-v8a)
apk_name() { [ "$1" = armeabi-v7a ] && echo "AsukaCine-tv-$1-release.apk" || echo "AsukaCine-$1-release.apk"; }

fail=0
bad() { fail=$((fail + 1)); echo "  ✗ $1"; }
ok()  { echo "  ✓ $1"; }

echo "== 1. native (libmpv + Rust liblpcore.so) =="
bash scripts/fetch-libmpv-android.sh "${ABIS[@]}" >/dev/null || { bad "libmpv 拉不到"; exit 1; }
for abi in "${ABIS[@]}"; do
  case "$abi" in
    arm64-v8a)   triple="aarch64-linux-android"; clang="aarch64-linux-android24-clang"; envk="CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER" ;;
    armeabi-v7a) triple="armv7-linux-androideabi"; clang="armv7a-linux-androideabi24-clang"; envk="CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER" ;;
    x86_64)      triple="x86_64-linux-android"; clang="x86_64-linux-android24-clang"; envk="CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER" ;;
    *) bad "不支持的 ABI: $abi"; exit 1 ;;
  esac
  NDK="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -n 1)}"
  TOOLBIN="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin | head -n 1)"
  export "$envk=$TOOLBIN/$clang"
  export "CC_${triple//-/_}=$TOOLBIN/$clang"
  export "AR_${triple//-/_}=$TOOLBIN/llvm-ar"
  ( cd "$ROOT/core-rs" && cargo build --release -p lp-ffi --target "$triple" ) || { bad "Rust 核心编译失败($abi)"; exit 1; }
  DEST="$ROOT/apps/android/shared/src/main/jniLibs/$abi/liblpcore.so"
  mkdir -p "$(dirname "$DEST")"
  cp -f "$ROOT/core-rs/target/$triple/release/liblpcore.so" "$DEST"
  "$TOOLBIN/llvm-strip" --strip-unneeded "$DEST" 2>/dev/null || true
done
ok "liblpcore.so + libmpv.so × ${#ABIS[@]}"

MOD="mobile"
[ "$IS_TV" = 1 ] && MOD="tv"
echo "== 2. :$MOD:assembleRelease =="
abis_csv="$(IFS=,; echo "${ABIS[*]}")"
( cd apps/android && ANDROID_HOME="$SDK" ./gradlew --no-daemon ":$MOD:assembleRelease" -Plp.abis="$abis_csv" -q ) \
  || { bad ":$MOD:assembleRelease 失败"; exit 1; }

mkdir -p "$OUT"
found=0
for abi in "${ABIS[@]}"; do
  apk="apps/android/$MOD/build/outputs/apk/release/$MOD-$abi-release.apk"
  [ -f "$apk" ] || { bad "没出 $abi 的包:$apk"; continue; }
  found=1
  base="$(apk_name "$abi")"
  cp -f "$apk" "$OUT/$base"

  echo "== 3. 验签 $base =="
  case "$base" in
    *unsigned*) bad "$base 是未签名包 —— release 变体没挂 signingConfig" ; continue ;;
  esac

  if unzip -l "$OUT/$base" | grep -qE 'META-INF/.*\.(RSA|EC|DSA)$'; then
    ok "v1 证书在"
  else
    bad "$base 里没有 META-INF 证书"
  fi
  if grep -aqs "APK Sig Block 42" "$OUT/$base"; then
    ok "APK Sig Block 42 在"
  else
    bad "$base 里没有 APK Sig Block 42(v2/v3 签名缺失)"
  fi

  sz=$(( $(stat -c %s "$OUT/$base") / 1024 / 1024 ))
  echo "  体积 ${sz} MB"
  [ "$sz" -le 60 ] || bad "$base ${sz}MB 超预算(先看 .so 有没有 strip)"
done
[ "$found" = 1 ] || bad "release 目录里一个 APK 都没有"

printf '\n'
[ "$fail" = 0 ] && { echo "出包完成:$OUT"; ls -la "$OUT"; exit 0; }
echo "$fail 项没过。"
exit 1
