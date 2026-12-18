# Student trainer

Host process (Apple Silicon), outside Docker: Docker on macOS cannot see the GPU. It is the only part of MyFactory written in Python. Full plan in [docs/llm-plan.md](../docs/llm-plan.md).

```sh
python3 -m venv .venv-trainer
.venv-trainer/bin/pip install -r trainer/requirements.txt
.venv-trainer/bin/python trainer/trainer.py --serve
```

It asks `myfactory-api` (`--api`, `http://127.0.0.1:8080` by default) for jobs every 15 s:

- `train`: QLoRA with `mlx_lm lora` on the 4-bit base model (frozen weights; only the adapter is trained) with `MODELS_DIR/datasets/<version>/`, and leaves the adapter in `MODELS_DIR/adapters/<version>/` (with `train.log` and `hyperparams.json`). Then it generates the output for each benchmark case and returns it with its latency; the evaluation (build and tests in the sandbox, without AI) is done by `myfactory-code`. A version created without training (`train: false`) only runs the benchmark with the base model: this is the Checker, used to choose the base model.
- `serve`: points `MODELS_DIR/active` at the active version's adapter and writes `MODELS_DIR/active.env` (its base model). With `--serve`, it restarts `mlx_lm.server` on `127.0.0.1:8090` (`--port`). With no active version, it stops it.

`MODELS_DIR` (the repository's `models/` by default) is the same folder `myfactory-distill` mounts. The base model is never modified and adapters are not deleted: rolling back means activating another version.

In `.env`, so that `myfactory-code` calls the Student: `LOCAL_LLM_URL=http://host.docker.internal:8090`.

The `mlx-lm` commands (`mlx_lm lora`, `mlx_lm server`, `load`, `generate`) still need to be checked against the installed version; the version is recorded in each model version.

Tests (without MLX): `python3 -m unittest trainer/test_trainer.py`.
