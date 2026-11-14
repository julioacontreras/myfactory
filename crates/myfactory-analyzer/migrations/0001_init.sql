-- Esquema de myfactory-analyzer: su cola de análisis.
-- Se ejecuta con el search_path del rol myfactory_analyzer (esquema analyzer).

-- Cada fila es un trabajo de la cola y, al terminar, guarda su informe.
-- Los trabajadores toman los pendientes con SELECT ... FOR UPDATE SKIP LOCKED.
CREATE TABLE analyses (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    status        text NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    commit        text NOT NULL DEFAULT '',
    requested_by  text NOT NULL DEFAULT '',
    error         text NOT NULL DEFAULT '',
    result        jsonb,
    created_at    timestamptz NOT NULL DEFAULT now(),
    started_at    timestamptz,
    finished_at   timestamptz
);

CREATE INDEX analyses_queue_idx ON analyses (created_at) WHERE status = 'queued';
CREATE INDEX analyses_project_idx ON analyses (project_id, created_at DESC);
-- Un único análisis pendiente o en marcha por proyecto.
CREATE UNIQUE INDEX analyses_one_active_idx ON analyses (project_id)
    WHERE status IN ('queued', 'running');
