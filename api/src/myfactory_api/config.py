"""Configuración de myfactory-api, leída de variables de entorno."""

from pathlib import Path

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="", extra="ignore")

    # Carpeta de los sockets de los servicios internos.
    socket_dir: Path = Path("/run/myfactory")
    # Clave pública age para cifrar los secretos (o un fichero con ella,
    # montado como secreto de Docker). myfactory-api puede cifrar, no descifrar.
    age_public_key: str | None = None
    age_public_key_file: Path | None = None
    # Tamaño máximo de un zip importado (igual que en myfactory-memory).
    max_upload_bytes: int = 200 * 1024 * 1024
    # Tamaño de cada trozo del zip enviado por gRPC.
    upload_chunk_bytes: int = 1024 * 1024
    # Orígenes permitidos por CORS (el servidor de desarrollo de Vite).
    cors_origins: list[str] = ["http://localhost:5173", "http://127.0.0.1:5173"]
    # Intervalo de los comentarios que mantienen viva una conexión SSE.
    sse_heartbeat_seconds: float = 15.0

    def socket(self, service: str) -> Path:
        return self.socket_dir / f"{service}.sock"

    def public_key(self) -> str | None:
        if self.age_public_key:
            return self.age_public_key.strip()
        if self.age_public_key_file:
            return self.age_public_key_file.read_text().strip()
        return None
