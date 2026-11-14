-- Módulos: un proyecto tiene varios, cada uno con su carpeta y su plan.

CREATE TABLE modules (
    id             uuid PRIMARY KEY,
    project_id     uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    -- Único en el proyecto; es también el nombre de su carpeta.
    name           text NOT NULL,
    kind           text NOT NULL CHECK (kind IN ('frontend', 'api', 'service')),
    -- Carpeta de legacy/ de la que salió ('' si se creó a mano).
    source_path    text NOT NULL DEFAULT '',
    -- Análisis que lo propuso (NULL si se creó a mano).
    analysis_id    uuid,
    -- Parte del informe del análisis que le corresponde.
    analysis       jsonb,
    plan_markdown  text NOT NULL DEFAULT '',
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name)
);

-- El análisis y el plan ya no son del proyecto. El plan que tuviera un
-- proyecto queda pendiente hasta que una persona le pone nombre a su módulo.
ALTER TABLE projects DROP COLUMN analysis;
ALTER TABLE projects RENAME COLUMN plan_markdown TO pending_plan_markdown;
