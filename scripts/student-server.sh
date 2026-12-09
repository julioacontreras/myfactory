#!/bin/sh
# Arranca el Student en el host: mlx_lm.server con el modelo base y, si hay
# uno activo, su adaptador LoRA. Va fuera de Docker: Docker en macOS no ve la
# GPU. Escucha solo en 127.0.0.1 (Docker Desktop llega por host.docker.internal).
# myfactory-code lo llama con LOCAL_LLM_URL=http://host.docker.internal:8090.
#
# Variables:
# - STUDENT_BASE_MODEL: modelo base (por defecto, Qwen2.5-Coder 1.5B a 4 bits).
# - MODELS_DIR: carpeta de los modelos (por defecto models/ del repositorio). Si
#   existe MODELS_DIR/active (enlace a adapters/<versión>), se usa.
# - STUDENT_PORT: puerto (por defecto 8090; el 8080 es el del frontend).
#
# Requiere: pip install mlx-lm (en un entorno virtual; ver trainer/README.md).
set -eu
BASE="${STUDENT_BASE_MODEL:-mlx-community/Qwen2.5-Coder-1.5B-Instruct-4bit}"
MODELS_DIR="${MODELS_DIR:-$(cd "$(dirname "$0")/.." && pwd)/models}"
PORT="${STUDENT_PORT:-8090}"

set -- --model "$BASE" --host 127.0.0.1 --port "$PORT"
if [ -e "$MODELS_DIR/active" ]; then
  set -- "$@" --adapter-path "$MODELS_DIR/active"
  echo "Student: $BASE con el adaptador $(readlink "$MODELS_DIR/active" || echo active)"
else
  echo "Student: $BASE sin adaptador"
fi
exec mlx_lm.server "$@"
