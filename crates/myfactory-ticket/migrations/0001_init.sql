-- Esquema de myfactory-ticket. Se ejecuta con el search_path del rol
-- myfactory_ticket (esquema ticket).

-- Un ticket de Jira por tarea de myfactory-code.
CREATE TABLE tickets (
    task_id     uuid PRIMARY KEY,
    project_id  uuid NOT NULL,
    plan_id     uuid NOT NULL,
    module_id   uuid,
    issue_key   text NOT NULL DEFAULT '',
    url         text NOT NULL DEFAULT '',
    state       text NOT NULL CHECK (state IN ('pending', 'created', 'failed')),
    error       text NOT NULL DEFAULT '',
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX tickets_project_idx ON tickets (project_id, plan_id);

-- Cola de acciones con Jira, en el orden de los pasos de Tracking. Las de un
-- mismo proyecto se hacen en orden: un ticket no se mueve antes de crearse.
CREATE TABLE actions (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  uuid NOT NULL,
    -- create_plan, transition o comment.
    kind        text NOT NULL CHECK (kind IN ('create_plan', 'transition', 'comment')),
    -- Plan (create_plan) o tarea (transition, comment).
    target_id   uuid NOT NULL,
    -- transition: categoría de estado de Jira (new, indeterminate, done).
    -- comment: el texto.
    payload     text NOT NULL DEFAULT '',
    status      text NOT NULL CHECK (status IN ('pending', 'done', 'skipped', 'failed')),
    attempts    integer NOT NULL DEFAULT 0,
    next_at     timestamptz NOT NULL DEFAULT now(),
    error       text NOT NULL DEFAULT '',
    step_id     bigint NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    -- Un paso de Tracking da como mucho una acción de cada tipo.
    UNIQUE (step_id, kind)
);

CREATE INDEX actions_pending_idx ON actions (project_id, id) WHERE status = 'pending';

-- Último paso de myfactory-tracking leído (una sola fila).
CREATE TABLE cursor (
    id       boolean PRIMARY KEY DEFAULT true CHECK (id),
    step_id  bigint NOT NULL
);
