-- Tablero de tasks: issues de Jira con la etiqueta «to-do» que MyFactory
-- recoge y resuelve de una en una.

-- Ajustes del tablero de cada proyecto. Un proyecto tiene tablero desde que
-- guarda sus ajustes.
CREATE TABLE board_settings (
    project_id       uuid PRIMARY KEY,
    resolve_in       text NOT NULL CHECK (resolve_in IN ('internal', 'external')),
    external_path    text NOT NULL DEFAULT '',
    enabled          boolean NOT NULL DEFAULT true,
    last_sync_at     timestamptz,
    last_sync_error  text NOT NULL DEFAULT '',
    updated_at       timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE board_tasks (
    id             uuid PRIMARY KEY,
    project_id     uuid NOT NULL,
    issue_key      text NOT NULL,
    url            text NOT NULL DEFAULT '',
    summary        text NOT NULL DEFAULT '',
    description    text NOT NULL DEFAULT '',
    labels         text[] NOT NULL DEFAULT '{}',
    board_column   text NOT NULL DEFAULT 'todo'
                   CHECK (board_column IN ('todo', 'doing', 'blocked', 'done', 'discarded')),
    -- Se copian de los ajustes del proyecto al empezar la task.
    resolve_in     text NOT NULL DEFAULT '',
    external_path  text NOT NULL DEFAULT '',
    plan_id        uuid,
    branch         text NOT NULL DEFAULT '',
    commit_sha     text NOT NULL DEFAULT '',
    result         text NOT NULL DEFAULT '',
    error          text NOT NULL DEFAULT '',
    -- La etiqueta «to-do» ya se quitó en Jira.
    label_removed  boolean NOT NULL DEFAULT false,
    heartbeat_at   timestamptz,
    created_at     timestamptz NOT NULL DEFAULT now(),
    started_at     timestamptz,
    finished_at    timestamptz,
    UNIQUE (project_id, issue_key)
);

-- Una task en curso por proyecto como mucho.
CREATE UNIQUE INDEX board_one_doing_idx ON board_tasks (project_id) WHERE board_column = 'doing';
CREATE INDEX board_todo_idx ON board_tasks (project_id, created_at) WHERE board_column = 'todo';
CREATE INDEX board_plan_idx ON board_tasks (plan_id) WHERE plan_id IS NOT NULL;
