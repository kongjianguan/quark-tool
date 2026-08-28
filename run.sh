#!/bin/bash
set -e
cd "$(dirname "$0")"

mkdir -p data/downloads

echo "Quark Flow 启动中（Rust backend + Tauri）"
exec pnpm tauri dev
