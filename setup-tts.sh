#!/usr/bin/env bash
# Cài mọi thứ ytdich cần trên macOS (Apple Silicon):
#   yt-dlp, ffmpeg, ollama (dịch offline) và VieNeu-TTS trong .venv-tts (Python 3.12).
# Chạy một lần:  ./setup-tts.sh
set -euo pipefail
cd "$(dirname "$0")"

VENV=".venv-tts"
PY_VERSION="3.12"
MODEL="${YTDICH_MODEL:-gemma3:12b}"

need_brew() { command -v "$1" >/dev/null 2>&1 || brew install "$2"; }
need_brew yt-dlp yt-dlp
need_brew ffmpeg ffmpeg
need_brew ollama ollama

if [ -x "$VENV/bin/python" ] && "$VENV/bin/python" -c "import vieneu" 2>/dev/null; then
  echo "[setup] $VENV đã có VieNeu-TTS"
else
  UV="$(command -v uv || echo "$HOME/.local/bin/uv")"
  if [ ! -x "$UV" ]; then
    echo "[setup] cài uv (trình quản lý Python)"
    curl -LsSf https://astral.sh/uv/install.sh | sh
    UV="$HOME/.local/bin/uv"
  fi
  echo "[setup] tạo $VENV (Python $PY_VERSION) và cài VieNeu-TTS + torch (GPU Mac)"
  "$UV" venv --python "$PY_VERSION" "$VENV"
  "$UV" pip install --python "$VENV/bin/python" "vieneu>=3.8" torch
fi

echo "[setup] tải trước model VieNeu (lần đầu vài trăm MB)"
"$VENV/bin/python" -c "from vieneu import Vieneu; Vieneu()" >/dev/null 2>&1 || true

echo "[setup] tải model dịch $MODEL (lần đầu ~8 GB)"
if ! curl -s localhost:11434/api/version >/dev/null; then
  (OLLAMA_NUM_PARALLEL=8 OLLAMA_FLASH_ATTENTION=1 nohup ollama serve >/dev/null 2>&1 &)
  sleep 3
fi
ollama pull "$MODEL"

echo "[setup] build ytdich"
cargo build --release
echo "[setup] xong. Chạy: ./target/release/ytdich"
