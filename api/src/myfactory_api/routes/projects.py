"""Proyectos y ajustes de IA."""

from typing import Annotated

from fastapi import APIRouter, Depends, Query, Response

from myfactory.memory.v1 import memory_pb2 as mem

from ..clients import Clients
from ..deps import clients
from ..models import (
    LlmSettings,
    LlmSettingsIn,
    Project,
    ProjectIn,
    ProjectPage,
    ProjectPatch,
    dict_to_struct,
)

router = APIRouter(prefix="/api/projects", tags=["projects"])
C = Annotated[Clients, Depends(clients)]


@router.get("")
async def list_projects(
    c: C,
    page_size: Annotated[int, Query(ge=1, le=200)] = 50,
    page_token: str = "",
) -> ProjectPage:
    r = await c.projects.ListProjects(
        mem.ListProjectsRequest(page_size=page_size, page_token=page_token)
    )
    return ProjectPage(
        projects=[Project.of(p) for p in r.projects],
        next_page_token=r.next_page_token or None,
    )


@router.post("", status_code=201)
async def create_project(body: ProjectIn, c: C) -> Project:
    return Project.of(await c.projects.CreateProject(mem.CreateProjectRequest(name=body.name)))


@router.get("/{project_id}")
async def get_project(project_id: str, c: C) -> Project:
    return Project.of(await c.projects.GetProject(mem.GetProjectRequest(project_id=project_id)))


@router.patch("/{project_id}")
async def update_project(project_id: str, body: ProjectPatch, c: C) -> Project:
    req = mem.UpdateProjectRequest(project_id=project_id)
    if body.analysis is not None:
        req.analysis.CopyFrom(dict_to_struct(body.analysis))
    if body.plan_markdown is not None:
        req.plan_markdown = body.plan_markdown
    return Project.of(await c.projects.UpdateProject(req))


@router.delete("/{project_id}", status_code=204)
async def delete_project(project_id: str, c: C) -> Response:
    await c.projects.DeleteProject(mem.DeleteProjectRequest(project_id=project_id))
    return Response(status_code=204)


@router.get("/{project_id}/settings/llm")
async def get_llm_settings(project_id: str, c: C) -> LlmSettings:
    return LlmSettings.of(
        await c.projects.GetLlmSettings(mem.GetLlmSettingsRequest(project_id=project_id))
    )


@router.put("/{project_id}/settings/llm")
async def update_llm_settings(project_id: str, body: LlmSettingsIn, c: C) -> LlmSettings:
    return LlmSettings.of(
        await c.projects.UpdateLlmSettings(
            mem.UpdateLlmSettingsRequest(
                project_id=project_id, overrides=dict_to_struct(body.overrides)
            )
        )
    )
