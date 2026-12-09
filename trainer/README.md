# Entrenador del Student

Proceso del host (Apple Silicon), fuera de Docker: Docker en macOS no ve la GPU. Es la única pieza de MyFactory en Python. Plan completo en [docs/llm-plan.md](../docs/llm-plan.md).

```sh
python3 -m venv .venv-trainer
.venv-trainer/bin/pip install -r trainer/requirements.txt
.venv-trainer/bin/python trainer/trainer.py --serve
```

Pide sus trabajos a `myfactory-api` (`--api`, por defecto `http://127.0.0.1:8080`) cada 15 s:

- `train`: QLoRA con `mlx_lm lora` sobre el modelo base a 4 bits (pesos congelados; solo se entrena el adaptador) con `MODELS_DIR/datasets/<versión>/`, y deja el adaptador en `MODELS_DIR/adapters/<versión>/` (con `train.log` y `hyperparams.json`). Después genera la salida de cada caso del benchmark y la devuelve con su latencia; la evaluación (build y tests en el sandbox, sin IA) la hace `myfactory-code`. Una versión creada sin entrenar (`train: false`) solo genera el benchmark con el modelo base: es el Checker, para elegir el modelo base.
- `serve`: apunta `MODELS_DIR/active` al adaptador de la versión activa y escribe `MODELS_DIR/active.env` (su modelo base). Con `--serve`, reinicia `mlx_lm.server` en `127.0.0.1:8090` (`--port`). Sin versión activa, lo para.

`MODELS_DIR` (por defecto `models/` del repositorio) es la misma carpeta que monta `myfactory-distill`. El modelo base nunca se modifica y los adaptadores no se borran: volver atrás es activar otra versión.

En `.env`, para que `myfactory-code` llame al Student: `LOCAL_LLM_URL=http://host.docker.internal:8090`.

Las órdenes de `mlx-lm` (`mlx_lm lora`, `mlx_lm server`, `load`, `generate`) están por comprobar con la versión que se instale; la versión queda en cada versión del modelo.

Pruebas (sin MLX): `python3 -m unittest trainer/test_trainer.py`.
