"""Clientes gRPC de los servicios internos, sobre Unix Domain Sockets."""

import grpc

from myfactory.memory.v1 import memory_pb2_grpc
from myfactory.tracking.v1 import tracking_pb2_grpc

from .config import Settings


class Clients:
    """Canales y stubs. Se crean al primer uso, dentro del bucle de eventos."""

    def __init__(self, settings: Settings) -> None:
        self._settings = settings
        self._channels: dict[str, grpc.aio.Channel] = {}

    def _channel(self, service: str) -> grpc.aio.Channel:
        if service not in self._channels:
            target = f"unix://{self._settings.socket(service)}"
            self._channels[service] = grpc.aio.insecure_channel(
                target,
                options=[
                    # Con unix://, grpcio usa la ruta del socket como :authority de
                    # HTTP/2, y el servidor (tonic/hyper) la rechaza por no válida.
                    ("grpc.default_authority", "localhost"),
                    ("grpc.max_receive_message_length", 64 * 1024 * 1024),
                    ("grpc.max_send_message_length", 64 * 1024 * 1024),
                ],
            )
        return self._channels[service]

    @property
    def projects(self) -> memory_pb2_grpc.ProjectServiceStub:
        return memory_pb2_grpc.ProjectServiceStub(self._channel("myfactory-memory"))

    @property
    def values(self) -> memory_pb2_grpc.ValueServiceStub:
        return memory_pb2_grpc.ValueServiceStub(self._channel("myfactory-memory"))

    @property
    def workspace(self) -> memory_pb2_grpc.WorkspaceServiceStub:
        return memory_pb2_grpc.WorkspaceServiceStub(self._channel("myfactory-memory"))

    @property
    def tracking(self) -> tracking_pb2_grpc.TrackingServiceStub:
        return tracking_pb2_grpc.TrackingServiceStub(self._channel("myfactory-tracking"))

    async def close(self) -> None:
        for channel in self._channels.values():
            await channel.close()
        self._channels.clear()
