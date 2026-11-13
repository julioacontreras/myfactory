"""Valores del proyecto (página Settings). Los secretos se cifran aquí con la
clave pública age antes de enviarlos; su valor nunca vuelve al frontend."""

from typing import Annotated

from fastapi import APIRouter, Depends, HTTPException, Response

from myfactory.memory.v1 import memory_pb2 as mem

from .. import crypto
from ..clients import Clients
from ..config import Settings
from ..deps import clients, settings
from ..models import Value, ValueIn

router = APIRouter(prefix="/api/projects/{project_id}/values", tags=["values"])
C = Annotated[Clients, Depends(clients)]
S = Annotated[Settings, Depends(settings)]

REQUESTER = "myfactory-api"


@router.get("")
async def list_values(project_id: str, c: C) -> list[Value]:
    r = await c.values.ListValues(mem.ListValuesRequest(project_id=project_id))
    return [Value.of(v) for v in r.values]


@router.put("/{name}")
async def set_value(project_id: str, name: str, body: ValueIn, c: C, s: S) -> Value:
    raw = body.value.encode()
    if body.is_secret:
        try:
            raw = crypto.encrypt(raw, s.public_key())
        except crypto.SecretsDisabled as e:
            raise HTTPException(status_code=503, detail=str(e)) from e
    r = await c.values.SetValue(
        mem.SetValueRequest(
            project_id=project_id,
            name=name,
            is_secret=body.is_secret,
            value=raw,
            destination=body.destination,
            environment=body.environment,
            requested_by=REQUESTER,
        )
    )
    return Value.of(r)


@router.delete("/{name}", status_code=204)
async def delete_value(project_id: str, name: str, c: C) -> Response:
    await c.values.DeleteValue(
        mem.DeleteValueRequest(project_id=project_id, name=name, requested_by=REQUESTER)
    )
    return Response(status_code=204)
