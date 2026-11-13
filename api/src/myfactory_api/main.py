"""Aplicación FastAPI de myfactory-api.

Sin autenticación por ahora: solo debe ser accesible desde 127.0.0.1 o una
red privada (ver Seguridad en docs/plan.md).
"""

import logging
from contextlib import asynccontextmanager

import grpc
from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware

from .clients import Clients
from .config import Settings
from .errors import grpc_error_handler
from .routes import projects, tracking, values, workspace


def create_app(settings: Settings | None = None) -> FastAPI:
    settings = settings or Settings()

    @asynccontextmanager
    async def lifespan(app: FastAPI):
        yield
        await app.state.clients.close()

    app = FastAPI(title="MyFactory API", version="0.1.0", lifespan=lifespan)
    app.state.settings = settings
    app.state.clients = Clients(settings)
    app.add_exception_handler(grpc.aio.AioRpcError, grpc_error_handler)
    app.add_middleware(
        CORSMiddleware,
        allow_origins=settings.cors_origins,
        allow_methods=["*"],
        allow_headers=["*"],
    )
    for r in (projects.router, values.router, workspace.router, tracking.router):
        app.include_router(r)

    @app.get("/api/health", tags=["health"])
    async def health() -> dict[str, str]:
        return {"status": "ok"}

    return app


logging.basicConfig(level=logging.INFO)
app = create_app()
