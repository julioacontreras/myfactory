-- Esquema de myfactory-ship: su cola de generación de ficheros de despliegue.
-- Se ejecuta con el search_path del rol myfactory_ship (esquema ship).

-- Una ejecución genera los ficheros de todos los módulos de un proyecto.
-- Los trabajadores toman las pendientes con SELECT ... FOR UPDATE SKIP LOCKED.
CREATE TABLE runs (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    status        text NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    requested_by  text NOT NULL DEFAULT '',
    error         text NOT NULL DEFAULT '',
    commit        text NOT NULL DEFAULT '',
    -- Lo generado: módulos (ficheros, avisos...) y ficheros del proyecto.
    result        jsonb,
    cost_micros   bigint NOT NULL DEFAULT 0,
    created_at    timestamptz NOT NULL DEFAULT now(),
    started_at    timestamptz,
    finished_at   timestamptz
);

CREATE INDEX runs_queue_idx ON runs (created_at) WHERE status = 'queued';
CREATE INDEX runs_project_idx ON runs (project_id, created_at DESC);
-- Una sola ejecución pendiente o en marcha por proyecto.
CREATE UNIQUE INDEX runs_one_active_idx ON runs (project_id)
    WHERE status IN ('queued', 'running');
