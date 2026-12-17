#!/usr/bin/env python3
"""Entrenador del Student (docs/llm-plan.md).

Corre en el host, fuera de Docker (Docker en macOS no ve la GPU), con MLX.
Es la única pieza de MyFactory en Python. Pide sus trabajos a myfactory-api:

- ``train``: entrena un adaptador LoRA sobre el modelo base cuantizado
  (QLoRA con ``mlx_lm lora``) con ``datasets/<versión>/`` y lo deja en
  ``adapters/<versión>/``. Después genera la salida de cada caso del
  benchmark (con el adaptador o, si ``train`` es falso, con el modelo base:
  el Checker) y la devuelve con su latencia. La evaluación (build y tests en
  el sandbox) la hace myfactory-code.
- ``serve``: apunta ``MODELS_DIR/active`` a la versión activa y, con
  ``--serve``, reinicia ``mlx_lm.server``.

El modelo base nunca se modifica y los adaptadores no se borran.

Uso::

    python trainer/trainer.py --api http://127.0.0.1:8080 --models-dir models --serve
"""

from __future__ import annotations

import argparse
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

POLL_SECONDS = 15
MAX_TOKENS = 4096


# --- API -----------------------------------------------------------------------


class Api:
    def __init__(self, base: str) -> None:
        self.base = base.rstrip("/")

    def post(self, path: str, body: dict[str, Any]) -> Any:
        req = urllib.request.Request(
            f"{self.base}{path}",
            data=json.dumps(body).encode(),
            headers={"content-type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=120) as r:
            return json.loads(r.read() or b"null")

    def claim(self, kinds: list[str], worker: str) -> dict[str, Any] | None:
        return self.post("/api/distill/jobs/claim", {"kinds": kinds, "worker": worker}).get("job")

    def finish(self, job_id: str, ok: bool, error: str = "", result: Any = None) -> None:
        self.post(
            f"/api/distill/jobs/{job_id}/finish",
            {"ok": ok, "error": error[-4000:], "result": result or {}},
        )


# --- Entrenamiento ---------------------------------------------------------------

# Pensados para un Mac de 16-18 GB: de uno en uno, con gradient
# checkpointing, y la pérdida solo sobre la respuesta (el fichero), no sobre
# el contexto. Los ejemplos más largos que max_seq_length se quitan: cortarlos
# dejaría fuera la respuesta, que va al final.
DEFAULTS: dict[str, Any] = {
    "iters": 600,
    "batch_size": 1,
    "num_layers": 16,
    "learning_rate": 1e-4,
    "max_seq_length": 12288,
    "lora_rank": 8,
    "lora_scale": 20.0,
    "lora_dropout": 0.0,
    "grad_checkpoint": True,
    "mask_prompt": True,
}

# Caracteres por token, a la baja (el código tiene tokens cortos): para
# quitar los ejemplos que no caben sin cargar el tokenizador.
CHARS_PER_TOKEN = 3.0

ANSI = re.compile(r"\x1b\[[0-9;]*m")
# Formato antiguo («Iter 10: Train loss 1.234») y tabla de mlx-lm >= 0.30
# («    10    1.234    350.1    2048» y «     1    val 1.675    144.05s»).
TRAIN_LOSS = re.compile(r"Iter (\d+): Train loss ([0-9.]+)")
VAL_LOSS = re.compile(r"Iter (\d+): Val loss ([0-9.]+)")
TRAIN_ROW = re.compile(r"^\s*(\d+)\s+([0-9]+\.[0-9]+)\s+[0-9.]+\s+\d+", re.M)
VAL_ROW = re.compile(r"^\s*(\d+)\s+val\s+([0-9.]+)", re.M)


def parse_losses(log: str) -> dict[str, Any]:
    """Pérdidas de la salida de ``mlx_lm lora``: la última de cada una."""
    log = ANSI.sub("", log)
    train = [(int(i), float(v)) for i, v in TRAIN_LOSS.findall(log) + TRAIN_ROW.findall(log)]
    val = [(int(i), float(v)) for i, v in VAL_LOSS.findall(log) + VAL_ROW.findall(log)]
    train.sort()
    val.sort()
    out: dict[str, Any] = {}
    if train:
        out["train_loss"] = train[-1][1]
        out["iters"] = train[-1][0]
    if val:
        out["valid_loss"] = val[-1][1]
    return out


def lora_config(hp: dict[str, Any]) -> dict[str, Any]:
    """Configuración de ``mlx_lm lora -c``: el rango y la escala del LoRA."""
    return {
        "lora_parameters": {
            "rank": int(hp["lora_rank"]),
            "scale": float(hp["lora_scale"]),
            "dropout": float(hp["lora_dropout"]),
        }
    }


def lora_command(base: str, data: Path, adapter: Path, hp: dict[str, Any], seed: int, config: Path) -> list[str]:
    return [
        sys.executable, "-m", "mlx_lm.lora",
        "--model", base,
        "--train",
        "--data", str(data),
        "--adapter-path", str(adapter),
        "--iters", str(int(hp["iters"])),
        "--batch-size", str(int(hp["batch_size"])),
        "--num-layers", str(int(hp["num_layers"])),
        "--learning-rate", str(float(hp["learning_rate"])),
        "--max-seq-length", str(int(hp["max_seq_length"])),
        "--seed", str(seed),
        "-c", str(config),
    ] + (["--grad-checkpoint"] if hp.get("grad_checkpoint") else []) + (
        ["--mask-prompt"] if hp.get("mask_prompt") else []
    )


def fits(line: str, max_chars: int) -> bool:
    msgs = json.loads(line)["messages"]
    return sum(len(m["content"]) for m in msgs) <= max_chars


def training_data(dataset: Path, into: Path, max_chars: int | None = None) -> tuple[Path, int]:
    """Los ficheros que lee ``mlx_lm lora``, sin los ejemplos que no caben
    (``max_chars``). Devuelve la carpeta y cuántos se quitaron.
    ``valid.jsonl`` necesita algo: si queda vacío se usa el último de
    entrenamiento."""
    into.mkdir(parents=True, exist_ok=True)

    def lines(name: str) -> list[str]:
        p = dataset / name
        return [l for l in p.read_text().splitlines() if l.strip()] if p.exists() else []

    train, valid = lines("train.jsonl"), lines("valid.jsonl")
    dropped = 0
    if max_chars:
        before = len(train) + len(valid)
        train = [l for l in train if fits(l, max_chars)]
        valid = [l for l in valid if fits(l, max_chars)]
        dropped = before - len(train) - len(valid)
    if not train:
        raise RuntimeError("ningún ejemplo de entrenamiento cabe en max_seq_length")
    if not valid:
        valid = train[-1:]
    (into / "train.jsonl").write_text("\n".join(train) + "\n")
    (into / "valid.jsonl").write_text("\n".join(valid) + "\n")
    return into, dropped


def mlx_version() -> str:
    try:
        import mlx_lm  # type: ignore

        return getattr(mlx_lm, "__version__", "")
    except Exception:
        return ""


def generate_benchmark(base: str, adapter: Path | None, benchmark: Path) -> list[dict[str, Any]]:
    """La salida del modelo para cada caso del benchmark, con su latencia."""
    from mlx_lm import generate, load  # type: ignore

    model, tokenizer = load(base, adapter_path=str(adapter) if adapter else None)
    out = []
    lines = benchmark.read_text().splitlines() if benchmark.exists() else []
    for line in lines:
        if not line.strip():
            continue
        case = json.loads(line)
        prompt = tokenizer.apply_chat_template(
            case["messages"], add_generation_prompt=True, tokenize=False
        )
        start = time.monotonic()
        # Con un dataset `fn` (Patch Student) cada caso trae su tope: una función.
        limit = int(case.get("max_tokens") or MAX_TOKENS)
        text = generate(model, tokenizer, prompt=prompt, max_tokens=limit, verbose=False)
        out.append(
            {
                "example_id": case["example_id"],
                "output": strip_fences(text),
                "latency_ms": int((time.monotonic() - start) * 1000),
            }
        )
    return out


def strip_fences(text: str) -> str:
    """Igual que el Student en myfactory-code: sin bloque ``` alrededor."""
    t = text.strip()
    if t.startswith("```"):
        body = t.split("\n", 1)[1] if "\n" in t else ""
        body = body.rstrip()
        if body.endswith("```"):
            body = body[:-3]
        return body.rstrip() + "\n"
    return t + "\n"


def run_train(models: Path, payload: dict[str, Any]) -> dict[str, Any]:
    base = payload["base_model"]
    hp = {**DEFAULTS, **(payload.get("hyperparams") or {})}
    dataset = models / payload["dataset_dir"]
    adapter: Path | None = None
    metrics: dict[str, Any] = {}
    if payload.get("train"):
        adapter = models / payload["adapter_path"]
        adapter.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory() as tmp:
            max_chars = int(int(hp["max_seq_length"]) * CHARS_PER_TOKEN)
            data, dropped = training_data(dataset, Path(tmp) / "data", max_chars)
            config = Path(tmp) / "lora.json"
            # mlx_lm lee YAML; JSON es YAML válido.
            config.write_text(json.dumps(lora_config(hp)))
            cmd = lora_command(base, data, adapter, hp, int(payload.get("seed") or 0), config)
            print("»", " ".join(cmd), flush=True)
            start = time.monotonic()
            p = subprocess.run(cmd, capture_output=True, text=True)
            log = p.stdout + p.stderr
            (adapter / "train.log").write_text(log)
            if p.returncode != 0:
                raise RuntimeError(f"mlx_lm lora falló ({p.returncode}): {log[-3000:]}")
            metrics = parse_losses(log)
            metrics["seconds"] = int(time.monotonic() - start)
            metrics["dropped_too_long"] = dropped
        (adapter / "hyperparams.json").write_text(json.dumps(hp, indent=2))
    benchmark = generate_benchmark(base, adapter, dataset / "benchmark.jsonl")
    return {"mlx_version": mlx_version(), "metrics": metrics, "benchmark": benchmark}


# --- Servir ------------------------------------------------------------------------


def point_active(models: Path, payload: dict[str, Any]) -> None:
    """``MODELS_DIR/active`` (enlace al adaptador) y ``active.env`` (el modelo
    base), que lee ``scripts/student-server.sh``."""
    link = models / "active"
    if link.is_symlink() or link.exists():
        link.unlink()
    env = models / "active.env"
    if not payload.get("version"):
        env.unlink(missing_ok=True)
        return
    if payload.get("adapter_path"):
        link.symlink_to(payload["adapter_path"])
    env.write_text(f"STUDENT_BASE_MODEL={payload['base_model']}\nSTUDENT_VERSION={payload['version']}\n")


class Server:
    """``mlx_lm.server`` como proceso hijo, con la versión activa."""

    def __init__(self, models: Path, port: int) -> None:
        self.models = models
        self.port = port
        self.proc: subprocess.Popen[bytes] | None = None

    def command(self) -> list[str] | None:
        env = self.models / "active.env"
        if not env.exists():
            return None
        values = dict(l.split("=", 1) for l in env.read_text().splitlines() if "=" in l)
        cmd = [
            sys.executable, "-m", "mlx_lm.server",
            "--model", values["STUDENT_BASE_MODEL"],
            "--host", "127.0.0.1",
            "--port", str(self.port),
        ]
        if (self.models / "active").exists():
            cmd += ["--adapter-path", str(self.models / "active")]
        return cmd

    def restart(self) -> None:
        self.stop()
        cmd = self.command()
        if cmd is None:
            print("Student parado: no hay versión activa", flush=True)
            return
        print("»", " ".join(cmd), flush=True)
        self.proc = subprocess.Popen(cmd)

    def stop(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self.proc = None


# --- Bucle -------------------------------------------------------------------------


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--api", default=os.environ.get("MYFACTORY_API", "http://127.0.0.1:8080"))
    ap.add_argument(
        "--models-dir",
        default=os.environ.get("MODELS_DIR", str(Path(__file__).resolve().parent.parent / "models")),
    )
    ap.add_argument("--serve", action="store_true", help="arranca y reinicia mlx_lm.server")
    ap.add_argument("--port", type=int, default=int(os.environ.get("STUDENT_PORT", "8090")))
    ap.add_argument("--once", action="store_true", help="un trabajo como mucho y termina")
    args = ap.parse_args()

    models = Path(args.models_dir).resolve()
    models.mkdir(parents=True, exist_ok=True)
    api = Api(args.api)
    worker = f"trainer@{socket.gethostname()}"
    server = Server(models, args.port) if args.serve else None
    if server:
        server.restart()
    kinds = ["train", "serve"]
    print(f"Entrenador en marcha: {api.base}, modelos en {models}", flush=True)
    try:
        while True:
            try:
                job = api.claim(kinds, worker)
            except (urllib.error.URLError, OSError) as e:
                print(f"myfactory-api no responde: {e}", flush=True)
                job = None
            if job:
                handle(api, models, server, job)
            if args.once:
                return 0
            if not job:
                time.sleep(POLL_SECONDS)
    except KeyboardInterrupt:
        return 0
    finally:
        if server:
            server.stop()


def handle(api: Api, models: Path, server: Server | None, job: dict[str, Any]) -> None:
    kind, payload = job["kind"], job.get("payload") or {}
    print(f"Trabajo {kind} {payload.get('version', '')}", flush=True)
    try:
        if kind == "train":
            result = run_train(models, payload)
        elif kind == "serve":
            point_active(models, payload)
            if server:
                server.restart()
            result = {"served": bool(server)}
        else:
            raise RuntimeError(f"trabajo desconocido: {kind}")
        api.finish(job["id"], True, result=result)
        print(f"Trabajo {kind} terminado", flush=True)
    except Exception as e:  # noqa: BLE001 - el error vuelve a la cola de distill
        print(f"Trabajo {kind} falló: {e}", flush=True)
        api.finish(job["id"], False, error=str(e))


if __name__ == "__main__":
    sys.exit(main())
