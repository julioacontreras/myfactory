"""Dependencias compartidas por las rutas."""

from fastapi import Request

from .clients import Clients
from .config import Settings


def clients(request: Request) -> Clients:
    return request.app.state.clients


def settings(request: Request) -> Settings:
    return request.app.state.settings
