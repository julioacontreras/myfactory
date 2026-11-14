-- Despliegues en el servidor del proyecto (una EC2 con Docker Compose).
CREATE TABLE deploys (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    status        text NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    requested_by  text NOT NULL DEFAULT '',
    error         text NOT NULL DEFAULT '',
    commit        text NOT NULL DEFAULT '',
    host          text NOT NULL DEFAULT '',
    release       text NOT NULL DEFAULT '',
    -- Salida de las órdenes remotas (sin secretos: nunca van en las órdenes).
    log           text NOT NULL DEFAULT '',
    warnings      jsonb NOT NULL DEFAULT '[]'::jsonb,
    created_at    timestamptz NOT NULL DEFAULT now(),
    started_at    timestamptz,
    finished_at   timestamptz
);

CREATE INDEX deploys_queue_idx ON deploys (created_at) WHERE status = 'queued';
CREATE INDEX deploys_project_idx ON deploys (project_id, created_at DESC);
-- Un solo despliegue pendiente o en marcha por proyecto.
CREATE UNIQUE INDEX deploys_one_active_idx ON deploys (project_id)
    WHERE status IN ('queued', 'running');
