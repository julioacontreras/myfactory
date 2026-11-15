-- Cola de extracción de reglas: una por módulo creado desde un análisis.
-- Lee los hechos de su parte (tabla facts), llama al LLM, valida con
-- myfactory-rules y escribe <módulo>/rules/ en un commit.
CREATE TABLE rules_extractions (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    module_id     uuid NOT NULL,
    status        text NOT NULL
                  CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'blocked')),
    requested_by  text NOT NULL DEFAULT '',
    error         text NOT NULL DEFAULT '',
    commit        text NOT NULL DEFAULT '',
    -- Coste de las llamadas al LLM, en millonésimas de dólar.
    cost_micros   bigint NOT NULL DEFAULT 0,
    report        jsonb,
    created_at    timestamptz NOT NULL DEFAULT now(),
    started_at    timestamptz,
    finished_at   timestamptz
);

CREATE INDEX rules_extractions_queue_idx ON rules_extractions (created_at)
    WHERE status = 'queued';
CREATE INDEX rules_extractions_module_idx ON rules_extractions (module_id, created_at DESC);
CREATE INDEX rules_extractions_project_idx ON rules_extractions (project_id);
-- Una sola extracción pendiente o en marcha por módulo.
CREATE UNIQUE INDEX rules_extractions_one_active_idx ON rules_extractions (module_id)
    WHERE status IN ('queued', 'running');
