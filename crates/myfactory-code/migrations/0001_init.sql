-- Esquema de myfactory-code: su cola de planes y tareas.
-- Se ejecuta con el search_path del rol myfactory_code (esquema code).

-- Un plan: el planificador lo convierte en tareas; una persona las aprueba.
CREATE TABLE plans (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    status        text NOT NULL CHECK (status IN ('planning', 'proposed', 'running', 'done', 'failed')),
    error         text NOT NULL DEFAULT '',
    base_commit   text NOT NULL DEFAULT '',
    requested_by  text NOT NULL DEFAULT '',
    -- Copias al empezar: el plan y los ajustes de IA no cambian a mitad.
    plan_markdown text NOT NULL DEFAULT '',
    llm_settings  jsonb NOT NULL DEFAULT '{}'::jsonb,
    cost_micros   bigint NOT NULL DEFAULT 0,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX plans_project_idx ON plans (project_id, created_at DESC);
CREATE INDEX plans_queue_idx ON plans (created_at) WHERE status = 'planning';
-- Un solo plan planificándose por proyecto.
CREATE UNIQUE INDEX plans_one_planning_idx ON plans (project_id) WHERE status = 'planning';

-- Una tarea = un trabajo de la cola = un worktree = un commit integrado.
CREATE TABLE tasks (
    id              uuid PRIMARY KEY,
    plan_id         uuid NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    project_id      uuid NOT NULL,
    seq             integer NOT NULL,
    title           text NOT NULL,
    description     text NOT NULL,
    files           jsonb NOT NULL DEFAULT '[]'::jsonb,
    acceptance      jsonb NOT NULL DEFAULT '[]'::jsonb,
    complexity      text NOT NULL CHECK (complexity IN ('low', 'medium', 'high')),
    depends_on      integer[] NOT NULL DEFAULT '{}',
    status          text NOT NULL CHECK (status IN ('proposed', 'queued', 'running', 'verifying',
                        'integrated', 'blocked', 'failed', 'cancelled', 'skipped')),
    status_reason   text NOT NULL DEFAULT '',
    cycles          integer NOT NULL DEFAULT 0,
    profile         text NOT NULL DEFAULT '',
    model           text NOT NULL DEFAULT '',
    cost_micros     bigint NOT NULL DEFAULT 0,
    -- Presupuesto extra concedido al reintentar.
    extra_budget_micros bigint NOT NULL DEFAULT 0,
    commit          text NOT NULL DEFAULT '',
    changed_paths   jsonb NOT NULL DEFAULT '[]'::jsonb,
    cancel_requested boolean NOT NULL DEFAULT false,
    queued_at       timestamptz,
    started_at      timestamptz,
    finished_at     timestamptz,
    UNIQUE (plan_id, seq)
);

CREATE INDEX tasks_queue_idx ON tasks (queued_at) WHERE status = 'queued';
CREATE INDEX tasks_project_idx ON tasks (project_id);
