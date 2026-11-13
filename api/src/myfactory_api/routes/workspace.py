"""Workspace: importación de zips, ficheros y rollback."""

import base64
from collections.abc import AsyncIterator
from typing import Annotated

from fastapi import APIRouter, Depends, HTTPException, Query, UploadFile

from myfactory.memory.v1 import memory_pb2 as mem

from ..clients import Clients
from ..config import Settings
from ..deps import clients, settings
from ..models import FileContent, FileList, Import, Rollback, RollbackIn

router = APIRouter(prefix="/api/projects/{project_id}", tags=["workspace"])
C = Annotated[Clients, Depends(clients)]
S = Annotated[Settings, Depends(settings)]


@router.post("/import", status_code=201)
async def import_zip(project_id: str, file: UploadFile, c: C, s: S) -> Import:
    """Importa un zip. Se envía a myfactory-memory en trozos, que lo valida."""
    if file.size is not None and file.size > s.max_upload_bytes:
        raise HTTPException(status_code=413, detail="el zip es demasiado grande")

    async def chunks() -> AsyncIterator[mem.ImportZipChunk]:
        yield mem.ImportZipChunk(
            metadata=mem.ImportZipMetadata(
                project_id=project_id,
                file_name=file.filename or "",
                size_bytes=file.size or 0,
            )
        )
        while data := await file.read(s.upload_chunk_bytes):
            yield mem.ImportZipChunk(data=data)

    r = await c.workspace.ImportZip(chunks())
    return Import(commit=r.commit, file_count=r.file_count)


@router.get("/files")
async def list_files(
    project_id: str,
    c: C,
    commit: str = "",
    prefix: str = "",
    recursive: bool = False,
) -> FileList:
    r = await c.workspace.ListFiles(
        mem.ListFilesRequest(
            project_id=project_id, commit=commit, prefix=prefix, recursive=recursive
        )
    )
    return FileList.of(r)


@router.get("/files/content")
async def read_file(
    project_id: str,
    c: C,
    path: Annotated[str, Query(min_length=1)],
    commit: str = "",
) -> FileContent:
    r = await c.workspace.ReadFiles(
        mem.ReadFilesRequest(project_id=project_id, commit=commit, paths=[path])
    )
    f = r.files[0]
    try:
        content, encoding = f.content.decode("utf-8"), "utf-8"
    except UnicodeDecodeError:
        content, encoding = base64.b64encode(f.content).decode(), "base64"
    return FileContent(
        commit=r.commit, path=f.path, encoding=encoding, content=content, truncated=f.truncated
    )


@router.post("/rollback")
async def rollback(project_id: str, body: RollbackIn, c: C) -> Rollback:
    r = await c.workspace.Rollback(
        mem.RollbackRequest(
            project_id=project_id,
            target_commit=body.target_commit,
            reason=body.reason,
            requested_by="usuario",
        )
    )
    return Rollback(previous_commit=r.previous_commit, head_commit=r.head_commit)
