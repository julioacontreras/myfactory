"""Modelos JSON de la API y su conversión desde los mensajes gRPC."""

from datetime import UTC, datetime
from typing import Any, Literal

from google.protobuf import json_format
from google.protobuf.struct_pb2 import Struct
from google.protobuf.timestamp_pb2 import Timestamp
from pydantic import BaseModel, Field

from myfactory.memory.v1 import memory_pb2 as mem
from myfactory.tracking.v1 import tracking_pb2 as trk


def ts(t: Timestamp) -> datetime | None:
    if not t.seconds and not t.nanos:
        return None
    return datetime.fromtimestamp(t.seconds + t.nanos / 1e9, tz=UTC)


def struct_to_dict(s: Struct) -> dict[str, Any]:
    return json_format.MessageToDict(s)


def dict_to_struct(d: dict[str, Any]) -> Struct:
    s = Struct()
    s.update(d)
    return s


# --- Proyectos ---------------------------------------------------------------


class ProjectIn(BaseModel):
    name: str = Field(min_length=1, max_length=100)


class ProjectPatch(BaseModel):
    analysis: dict[str, Any] | None = None
    plan_markdown: str | None = None


class Project(BaseModel):
    id: str
    name: str
    graph_database: str
    head_commit: str
    plan_markdown: str
    analysis: dict[str, Any] | None
    created_at: datetime | None
    updated_at: datetime | None

    @classmethod
    def of(cls, p: mem.Project) -> "Project":
        return cls(
            id=p.id,
            name=p.name,
            graph_database=p.graph_database,
            head_commit=p.head_commit,
            plan_markdown=p.plan_markdown,
            analysis=struct_to_dict(p.analysis) if p.HasField("analysis") else None,
            created_at=ts(p.created_at),
            updated_at=ts(p.updated_at),
        )


class ProjectPage(BaseModel):
    projects: list[Project]
    next_page_token: str | None


class LlmSettings(BaseModel):
    effective: dict[str, Any]
    overrides: dict[str, Any]

    @classmethod
    def of(cls, s: mem.LlmSettings) -> "LlmSettings":
        return cls(effective=struct_to_dict(s.effective), overrides=struct_to_dict(s.overrides))


class LlmSettingsIn(BaseModel):
    overrides: dict[str, Any]


# --- Valores del proyecto ----------------------------------------------------


class ValueIn(BaseModel):
    value: str = Field(min_length=1, max_length=48 * 1024)
    is_secret: bool = False
    destination: str = ""
    environment: str = ""


class Value(BaseModel):
    name: str
    is_secret: bool
    destination: str
    environment: str
    updated_at: datetime | None
    # Solo para valores que no son secretos.
    value: str | None

    @classmethod
    def of(cls, v: mem.ValueMetadata) -> "Value":
        return cls(
            name=v.name,
            is_secret=v.is_secret,
            destination=v.destination,
            environment=v.environment,
            updated_at=ts(v.updated_at),
            value=v.plain_value if v.HasField("plain_value") else None,
        )


# --- Workspace ---------------------------------------------------------------


class Import(BaseModel):
    commit: str
    file_count: int


class FileEntry(BaseModel):
    path: str
    is_dir: bool
    size_bytes: int


class FileList(BaseModel):
    commit: str
    entries: list[FileEntry]

    @classmethod
    def of(cls, r: mem.ListFilesResponse) -> "FileList":
        return cls(
            commit=r.commit,
            entries=[
                FileEntry(path=e.path, is_dir=e.is_dir, size_bytes=e.size_bytes) for e in r.entries
            ],
        )


class FileContent(BaseModel):
    commit: str
    path: str
    encoding: Literal["utf-8", "base64"]
    content: str
    truncated: bool


class RollbackIn(BaseModel):
    target_commit: str = Field(min_length=4, max_length=64)
    reason: str = Field(default="", max_length=2000)


class Rollback(BaseModel):
    previous_commit: str
    head_commit: str


# --- Tracking ----------------------------------------------------------------

STATUS = {
    trk.STEP_STATUS_STARTED: "started",
    trk.STEP_STATUS_PROGRESS: "progress",
    trk.STEP_STATUS_SUCCEEDED: "succeeded",
    trk.STEP_STATUS_FAILED: "failed",
    trk.STEP_STATUS_BLOCKED: "blocked",
}


class LlmUsage(BaseModel):
    purpose: str
    profile: str
    provider: str
    model: str
    input_tokens: int
    output_tokens: int
    cache_read_tokens: int
    cost_usd: float


class Step(BaseModel):
    id: int
    project_id: str | None
    service: str
    job_id: str | None
    parent_step_id: int | None
    action: str
    status: str
    commit: str | None
    message: str
    details: dict[str, Any]
    llm_usage: LlmUsage | None
    occurred_at: datetime | None

    @classmethod
    def of(cls, s: trk.Step) -> "Step":
        usage = None
        if s.HasField("llm_usage"):
            u = s.llm_usage
            usage = LlmUsage(
                purpose=u.purpose,
                profile=u.profile,
                provider=u.provider,
                model=u.model,
                input_tokens=u.input_tokens,
                output_tokens=u.output_tokens,
                cache_read_tokens=u.cache_read_tokens,
                cost_usd=u.cost_micros_usd / 1_000_000,
            )
        return cls(
            id=s.id,
            project_id=s.project_id or None,
            service=s.service,
            job_id=s.job_id or None,
            parent_step_id=s.parent_step_id or None,
            action=s.action,
            status=STATUS.get(s.status, "unknown"),
            commit=s.commit or None,
            message=s.message,
            details=struct_to_dict(s.details),
            llm_usage=usage,
            occurred_at=ts(s.occurred_at),
        )


class StepPage(BaseModel):
    steps: list[Step]
    next_before_id: int | None
