"""Tracking: historial de pasos y progreso en vivo por SSE.

El navegador reconecta solo si se corta la conexión y envía `Last-Event-ID`;
con él, la suscripción a myfactory-tracking continúa sin perder pasos.
"""

import asyncio
import contextlib
import json
from collections.abc import AsyncIterator
from typing import Annotated

import grpc
from fastapi import APIRouter, Depends, Header, Query, Request
from fastapi.responses import StreamingResponse

from myfactory.tracking.v1 import tracking_pb2 as trk

from ..clients import Clients
from ..config import Settings
from ..deps import clients, settings
from ..models import Step, StepPage

router = APIRouter(tags=["tracking"])
C = Annotated[Clients, Depends(clients)]
S = Annotated[Settings, Depends(settings)]


async def _list(c: Clients, project_id: str, before_id: int, page_size: int) -> StepPage:
    r = await c.tracking.ListSteps(
        trk.ListStepsRequest(project_id=project_id, before_id=before_id, page_size=page_size)
    )
    return StepPage(steps=[Step.of(s) for s in r.steps], next_before_id=r.next_before_id or None)


@router.get("/api/steps")
async def list_all_steps(
    c: C,
    before_id: Annotated[int, Query(ge=0)] = 0,
    page_size: Annotated[int, Query(ge=1, le=1000)] = 100,
) -> StepPage:
    return await _list(c, "", before_id, page_size)


@router.get("/api/projects/{project_id}/steps")
async def list_project_steps(
    project_id: str,
    c: C,
    before_id: Annotated[int, Query(ge=0)] = 0,
    page_size: Annotated[int, Query(ge=1, le=1000)] = 100,
) -> StepPage:
    return await _list(c, project_id, before_id, page_size)


def _event(step: trk.Step) -> str:
    data = Step.of(step).model_dump(mode="json")
    return f"id: {step.id}\nevent: step\ndata: {json.dumps(data, ensure_ascii=False)}\n\n"


async def _stream(
    request: Request, c: Clients, s: Settings, project_id: str, after_id: int
) -> AsyncIterator[str]:
    call = c.tracking.Subscribe(trk.SubscribeRequest(project_id=project_id, after_id=after_id))
    # Reintento del navegador si se corta: 3 s.
    yield "retry: 3000\n\n"
    queue: asyncio.Queue[str | None] = asyncio.Queue(maxsize=1000)

    async def pump() -> None:
        try:
            async for step in call:
                await queue.put(_event(step))
        except grpc.aio.AioRpcError as e:
            if e.code() != grpc.StatusCode.CANCELLED:
                await queue.put(f"event: error\ndata: {json.dumps({'detail': e.details()})}\n\n")
        finally:
            await queue.put(None)

    task = asyncio.create_task(pump())
    try:
        while True:
            try:
                item = await asyncio.wait_for(queue.get(), timeout=s.sse_heartbeat_seconds)
            except TimeoutError:
                if await request.is_disconnected():
                    break
                yield ": ping\n\n"
                continue
            if item is None:
                break
            yield item
    finally:
        call.cancel()
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task


def _sse(request: Request, c: Clients, s: Settings, project_id: str, last: str | None):
    after_id = int(last) if last and last.isdigit() else 0
    return StreamingResponse(
        _stream(request, c, s, project_id, after_id),
        media_type="text/event-stream",
        headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
    )


@router.get("/api/events")
async def all_events(
    request: Request,
    c: C,
    s: S,
    last_event_id: Annotated[str | None, Header()] = None,
) -> StreamingResponse:
    return _sse(request, c, s, "", last_event_id)


@router.get("/api/projects/{project_id}/events")
async def project_events(
    project_id: str,
    request: Request,
    c: C,
    s: S,
    last_event_id: Annotated[str | None, Header()] = None,
) -> StreamingResponse:
    return _sse(request, c, s, project_id, last_event_id)
