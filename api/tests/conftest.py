"""Entorno de extremo a extremo: Postgres real, los binarios de Rust de
myfactory-tracking y myfactory-memory sobre UDS, y la API en uvicorn.

Necesita TEST_DATABASE_URL (un usuario que pueda crear esquemas); sin ella,
las pruebas se saltan. TEST_MYGRAPH_ADDR es opcional.
"""

import asyncio
import os
import shutil
import socket
import subprocess
import tempfile
import uuid
from pathlib import Path
from urllib.parse import quote

import httpx
import psycopg
import pyrage
import pytest
import uvicorn

from myfactory_api.config import Settings
from myfactory_api.main import create_app

ROOT = Path(__file__).resolve().parents[2]
DB_URL = os.environ.get("TEST_DATABASE_URL")


def _with_schema(url: str, schema: str) -> str:
    sep = "&" if "?" in url else "?"
    return f"{url}{sep}options={quote(f'-c search_path={schema}')}"


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.fixture(scope="session")
def identity() -> pyrage.x25519.Identity:
    """Par de claves age: la API recibe la pública; la privada es del 'servicio'."""
    return pyrage.x25519.Identity.generate()


@pytest.fixture(scope="session")
def services(identity):
    if not DB_URL:
        pytest.skip("TEST_DATABASE_URL no definida")
    subprocess.run(
        ["cargo", "build", "-q", "-p", "myfactory-memory", "-p", "myfactory-tracking"],
        cwd=ROOT,
        check=True,
    )
    suffix = uuid.uuid4().hex[:12]
    schemas = {"memory": f"api_mem_{suffix}", "tracking": f"api_trk_{suffix}"}
    with psycopg.connect(DB_URL, autocommit=True) as conn:
        for s in schemas.values():
            conn.execute(f"CREATE SCHEMA {s}")

    # Ruta corta: macOS limita la ruta de un socket a 104 caracteres.
    work = Path(tempfile.mkdtemp(prefix="mf", dir="/tmp"))
    sockets = work / "run"
    procs = []
    for service, schema in (("tracking", schemas["tracking"]), ("memory", schemas["memory"])):
        env = {
            **os.environ,
            "DATABASE_URL": _with_schema(DB_URL, schema),
            "SOCKET_DIR": str(sockets),
            "WORKSPACES_DIR": str(work / "workspaces"),
            "RUST_LOG": "warn",
        }
        if service == "memory" and os.environ.get("TEST_MYGRAPH_ADDR"):
            env["MYGRAPH_ADDR"] = os.environ["TEST_MYGRAPH_ADDR"]
        procs.append(subprocess.Popen([ROOT / "target/debug" / f"myfactory-{service}"], env=env))
        sock = sockets / f"myfactory-{service}.sock"
        for _ in range(200):
            if sock.exists():
                break
            if procs[-1].poll() is not None:
                raise RuntimeError(f"myfactory-{service} terminó al arrancar")
            import time

            time.sleep(0.05)
        else:
            raise RuntimeError(f"myfactory-{service} no creó su socket")

    yield Settings(
        socket_dir=sockets, age_public_key=str(identity.to_public()), sse_heartbeat_seconds=0.5
    )

    for p in reversed(procs):
        p.terminate()
        p.wait(timeout=10)
    shutil.rmtree(work, ignore_errors=True)


@pytest.fixture(scope="session")
async def api(services):
    """La API en uvicorn sobre un puerto libre, y un cliente HTTP."""
    port = _free_port()
    server = uvicorn.Server(
        uvicorn.Config(create_app(services), host="127.0.0.1", port=port, log_level="warning")
    )
    task = asyncio.create_task(server.serve())
    while not server.started:
        await asyncio.sleep(0.02)
    async with httpx.AsyncClient(base_url=f"http://127.0.0.1:{port}", timeout=10) as client:
        yield client
    server.should_exit = True
    await task


@pytest.fixture
async def project(api):
    r = await api.post("/api/projects", json={"name": f"Proyecto {uuid.uuid4().hex[:8]}"})
    assert r.status_code == 201, r.text
    return r.json()
