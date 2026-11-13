"""Pruebas de extremo a extremo de myfactory-api."""

import asyncio
import io
import json
import zipfile

import grpc
import pyrage

from myfactory.memory.v1 import memory_pb2 as mem
from myfactory.memory.v1 import memory_pb2_grpc


def make_zip(files: dict[str, str]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, content in files.items():
            z.writestr(name, content)
    return buf.getvalue()


async def test_health(api):
    r = await api.get("/api/health")
    assert r.json() == {"status": "ok"}


async def test_projects_and_errors(api, project):
    pid = project["id"]
    assert len(project["head_commit"]) == 40

    r = await api.post("/api/projects", json={"name": project["name"]})
    assert r.status_code == 409
    r = await api.get("/api/projects/no-es-uuid")
    assert r.status_code == 400
    r = await api.get("/api/projects/00000000-0000-0000-0000-000000000000")
    assert r.status_code == 404

    r = await api.patch(f"/api/projects/{pid}", json={"plan_markdown": "# Plan"})
    assert r.json()["plan_markdown"] == "# Plan"
    r = await api.get("/api/projects", params={"page_size": 200})
    assert pid in [p["id"] for p in r.json()["projects"]]

    r = await api.get(f"/api/projects/{pid}/settings/llm")
    assert r.json()["effective"]["profiles"]["deep"]["model"] == "claude-opus-5-5"
    r = await api.put(
        f"/api/projects/{pid}/settings/llm",
        json={"overrides": {"purposes": {"review": "deep"}}},
    )
    assert r.json()["effective"]["purposes"]["review"] == "deep"
    r = await api.put(
        f"/api/projects/{pid}/settings/llm",
        json={"overrides": {"profiles": {"fast": {"model": "otro"}}}},
    )
    assert r.status_code == 400
    assert "no ofrece" in r.json()["detail"]

    r = await api.delete(f"/api/projects/{pid}")
    assert r.status_code == 204
    r = await api.get(f"/api/projects/{pid}")
    assert r.status_code == 404


async def test_secrets_are_encrypted_with_the_public_key(api, project, services, identity):
    pid = project["id"]
    r = await api.put(f"/api/projects/{pid}/values/API_URL", json={"value": "https://x"})
    assert r.json()["value"] == "https://x"
    r = await api.put(
        f"/api/projects/{pid}/values/DB_PASSWORD",
        json={
            "value": "s3cr3t",
            "is_secret": True,
            "destination": "github",
            "environment": "production",
        },
    )
    assert r.status_code == 200, r.text
    assert r.json()["value"] is None

    listed = (await api.get(f"/api/projects/{pid}/values")).json()
    assert {v["name"]: v["value"] for v in listed} == {"API_URL": "https://x", "DB_PASSWORD": None}
    assert "s3cr3t" not in json.dumps(listed)

    # Un servicio con la clave privada lo descifra; myfactory-memory solo tiene el cifrado.
    target = f"unix://{services.socket('myfactory-memory')}"
    async with grpc.aio.insecure_channel(
        target, options=[("grpc.default_authority", "localhost")]
    ) as ch:
        got = await memory_pb2_grpc.ValueServiceStub(ch).GetSecret(
            mem.GetSecretRequest(project_id=pid, name="DB_PASSWORD", requested_by="myfactory-ship")
        )
    assert got.ciphertext.startswith(b"age-encryption.org/v1\n")
    assert pyrage.decrypt(got.ciphertext, [identity]) == b"s3cr3t"

    r = await api.delete(f"/api/projects/{pid}/values/DB_PASSWORD")
    assert r.status_code == 204


async def test_import_files_and_rollback(api, project):
    pid = project["id"]
    zip1 = make_zip({"app-main/README.md": "# App", "app-main/src/main.py": "print('hola')"})
    r = await api.post(
        f"/api/projects/{pid}/import", files={"file": ("app.zip", zip1, "application/zip")}
    )
    assert r.status_code == 201, r.text
    first = r.json()
    assert first["file_count"] == 2

    r = await api.get(f"/api/projects/{pid}/files", params={"recursive": "true"})
    assert [e["path"] for e in r.json()["entries"]] == ["README.md", "src/main.py"]
    r = await api.get(f"/api/projects/{pid}/files/content", params={"path": "src/main.py"})
    body = r.json()
    assert (body["encoding"], body["content"]) == ("utf-8", "print('hola')")

    zip2 = make_zip({"index.html": "<h1>"})
    await api.post(
        f"/api/projects/{pid}/import", files={"file": ("v2.zip", zip2, "application/zip")}
    )
    r = await api.post(
        f"/api/projects/{pid}/rollback", json={"target_commit": first["commit"], "reason": "volver"}
    )
    assert r.json()["head_commit"] == first["commit"]
    r = await api.get(f"/api/projects/{pid}/files", params={"recursive": "true"})
    assert len(r.json()["entries"]) == 2

    r = await api.post(
        f"/api/projects/{pid}/import", files={"file": ("x.zip", b"no es un zip", "application/zip")}
    )
    assert r.status_code == 400

    steps = (await api.get(f"/api/projects/{pid}/steps")).json()["steps"]
    actions = [s["action"] for s in steps]
    assert actions[:2] == ["workspace.rollback", "workspace.import"]
    assert steps[0]["status"] == "succeeded"


async def _read_events(response, n: int) -> list[dict]:
    """Lee n eventos `step` de un stream SSE."""
    events, current = [], {}
    async for line in response.aiter_lines():
        if line.startswith("id: "):
            current["id"] = int(line[4:])
        elif line.startswith("data: "):
            current["data"] = json.loads(line[6:])
        elif line == "" and "data" in current:
            events.append(current)
            current = {}
            if len(events) == n:
                return events
    return events


async def test_sse_progress_and_resume(api, project):
    pid = project["id"]
    url = f"/api/projects/{pid}/events"
    async with api.stream("GET", url) as resp:
        assert resp.headers["content-type"].startswith("text/event-stream")
        reader = asyncio.create_task(_read_events(resp, 2))
        await asyncio.sleep(0.3)
        await api.put(f"/api/projects/{pid}/values/A", json={"value": "1"})
        await api.put(f"/api/projects/{pid}/values/B", json={"value": "2"})
        events = await asyncio.wait_for(reader, timeout=10)
    assert [e["data"]["action"] for e in events] == ["value.set", "value.set"]
    assert all(e["data"]["project_id"] == pid for e in events)

    # Mientras no hay conexión ocurre otro paso; al reconectar con
    # Last-Event-ID llega lo que faltaba.
    await api.put(f"/api/projects/{pid}/values/C", json={"value": "3"})
    async with api.stream("GET", url, headers={"Last-Event-ID": str(events[-1]["id"])}) as resp:
        missed = await asyncio.wait_for(_read_events(resp, 1), timeout=10)
    assert missed[0]["data"]["details"]["name"] == "C"
