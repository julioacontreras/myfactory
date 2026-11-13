-- Esquema de myfactory-tracking: pasos de todos los servicios.
-- Se ejecuta con el search_path del rol myfactory_tracking (esquema tracking).

CREATE TABLE steps (
    -- Creciente: Subscribe reanuda desde el último id recibido.
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      uuid,
    service         text NOT NULL,
    job_id          text,
    parent_step_id  bigint REFERENCES steps (id),
    action          text NOT NULL,
    status          text NOT NULL
                    CHECK (status IN ('started', 'progress', 'succeeded', 'failed', 'blocked')),
    commit          text,
    message         text NOT NULL DEFAULT '',
    -- Nunca contiene secretos.
    details         jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Uso de IA, si el paso llamó a un modelo.
    llm_purpose            text,
    llm_profile            text,
    llm_provider           text,
    llm_model              text,
    llm_input_tokens       bigint,
    llm_output_tokens      bigint,
    llm_cache_read_tokens  bigint,
    llm_cost_micros_usd    bigint,
    occurred_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX steps_project_id_idx ON steps (project_id, id DESC);
CREATE INDEX steps_job_idx ON steps (job_id, id) WHERE job_id IS NOT NULL;
CREATE INDEX steps_service_idx ON steps (service, id DESC);
