#!/bin/sh
# Arranca el Student en el host: mlx_lm.server con el modelo base y, si hay
# uno activo, su adaptador LoRA. Va fuera de Docker: Docker en macOS no ve la
# GPU. Escucha solo en 127.0.0.1 (Docker Desktop llega por host.docker.internal).
# myfactory-code lo llama con LOCAL_LLM_URL=http://host.docker.internal:8090.
#
# Lo normal es dejarlo al entrenador (`python trainer/trainer.py --serve`), que
# lo reinicia al activar otra versión. Este script sirve para arrancarlo a mano.
#
# Variables:
# - MODELS_DIR: carpeta de los modelos (por defecto models/ del repositorio).
#   Si existe MODELS_DIR/active.env (lo escribe el entrenador), su
#   STUDENT_BASE_MODEL y el adaptador MODELS_DIR/active son los de la versión
#   activa.
# - STUDENT_BASE_MODEL: modelo base sin versión activa (por defecto, Qwen2.5-Coder
#   1.5B a 4 bits).
# - STUDENT_PORT: puerto (por defecto 8090; el 8080 es el del frontend).
#
# Requiere mlx-lm (ver trainer/README.md).
set -eu
MODELS_DIR="${MODELS_DIR:-$(cd "$(dirname "$0")/.." && pwd)/models}"
if [ -f "$MODELS_DIR/active.env" ]; then
  # shellcheck disable=SC1091
  . "$MODELS_DIR/active.env"
fi
BASE="${STUDENT_BASE_MODEL:-mlx-community/Qwen2.5-Coder-1.5B-Instruct-4bit}"
PORT="${STUDENT_PORT:-8090}"

set -- --model "$BASE" --host 127.0.0.1 --port "$PORT"
if [ -e "$MODELS_DIR/active" ]; then
  set -- "$@" --adapter-path "$MODELS_DIR/active"
  echo "Student ${STUDENT_VERSION:-}: $BASE con el adaptador $(readlink "$MODELS_DIR/active" || echo active)"
else
  echo "Student: $BASE sin adaptador"
fi
exec python3 -m mlx_lm.server "$@"
