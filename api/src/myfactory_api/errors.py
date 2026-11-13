"""Traducción de los errores gRPC a respuestas HTTP."""

import logging

import grpc
from fastapi import Request
from fastapi.responses import JSONResponse

log = logging.getLogger(__name__)

STATUS = {
    grpc.StatusCode.INVALID_ARGUMENT: 400,
    grpc.StatusCode.NOT_FOUND: 404,
    grpc.StatusCode.ALREADY_EXISTS: 409,
    grpc.StatusCode.FAILED_PRECONDITION: 409,
    grpc.StatusCode.RESOURCE_EXHAUSTED: 413,
    grpc.StatusCode.UNAVAILABLE: 503,
    grpc.StatusCode.DEADLINE_EXCEEDED: 504,
}


async def grpc_error_handler(_: Request, exc: grpc.aio.AioRpcError) -> JSONResponse:
    code = exc.code()
    status = STATUS.get(code, 500)
    if status >= 500:
        log.error("error gRPC %s: %s", code.name, exc.details())
    # Si el servicio no responde, no se exponen detalles internos.
    detail = exc.details() if status < 500 else "servicio interno no disponible"
    if code == grpc.StatusCode.UNAVAILABLE and exc.details() and "auditoría" in exc.details():
        detail = exc.details()
    return JSONResponse(status_code=status, content={"detail": detail, "code": code.name})
