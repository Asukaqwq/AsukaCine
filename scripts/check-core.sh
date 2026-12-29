#!/usr/bin/env bash
# 纯 Rust 核心层门禁。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "===== 1. core-rs workspace 单测 ====="
( cd "$ROOT/core-rs" && cargo test --workspace )

echo "===== 2. windows-slint 单测 ====="
( cd "$ROOT/apps/windows-slint" && cargo test --release )

echo "核心层门禁:全部通过。"
