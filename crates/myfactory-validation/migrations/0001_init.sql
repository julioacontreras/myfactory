-- Esquema de myfactory-validation: su cola de validaciones.
-- Se ejecuta con el search_path del rol myfactory_validation (esquema validation).

-- Una validación prueba los módulos api y service de un proyecto en el
-- sandbox. Los trabajadores toman las pendientes con SELECT ... FOR UPDATE
-- SKIP LOCKED.
CREATE TABLE validations (
    id                uuid PRIMARY KEY,
    project_id        uuid NOT NULL,
    -- Vacío = todos los api y service del proyecto.
    module_ids        uuid[] NOT NULL DEFAULT '{}',
    status            text NOT NULL
                      CHECK (status IN ('queued', 'running', 'passed', 'failed', 'error', 'cancelled')),
    requested_by      text NOT NULL DEFAULT '',
    commit            text NOT NULL DEFAULT '',
    error             text NOT NULL DEFAULT '',
    stage             text NOT NULL DEFAULT '',
    -- Módulos y casos con su resultado.
    result            jsonb,
    passed            integer NOT NULL DEFAULT 0,
    failed            integer NOT NULL DEFAULT 0,
    skipped           integer NOT NULL DEFAULT 0,
    cancel_requested  boolean NOT NULL DEFAULT false,
    created_at        timestamptz NOT NULL DEFAULT now(),
    started_at        timestamptz,
    finished_at       timestamptz
);

CREATE INDEX validations_queue_idx ON validations (created_at) WHERE status = 'queued';
CREATE INDEX validations_project_idx ON validations (project_id, created_at DESC);
-- Una sola validación pendiente o en marcha por proyecto: usan la misma
-- copia del sandbox.
CREATE UNIQUE INDEX validations_one_active_idx ON validations (project_id)
    WHERE status IN ('queued', 'running');
