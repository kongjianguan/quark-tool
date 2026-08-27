#!/bin/bash
set -e
cd "$(dirname "$0")"

if [ ! -d .venv ]; then
  python3 -m venv .venv
fi
source .venv/bin/activate
pip install -q -r requirements.txt
mkdir -p data/downloads

echo "Quark Tool 启动中: http://127.0.0.1:8321"
exec python -m uvicorn app.main:app --host 127.0.0.1 --port 8321
