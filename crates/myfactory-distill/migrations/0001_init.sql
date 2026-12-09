-- Esquema distill: ejemplos, intentos fallidos del Student, datasets,
-- versiones del modelo y la cola de trabajos. Solo lo usa myfactory-distill.

CREATE TABLE examples (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    module        text NOT NULL,
    module_kind   text NOT NULL DEFAULT '',
    operation     text NOT NULL,
    task_id       text NOT NULL DEFAULT '',
    base_commit   text NOT NULL DEFAULT '',
    commit        text NOT NULL DEFAULT '',
    origin        text NOT NULL CHECK (origin IN ('teacher', 'student', 'teacher_correction')),
    status        text NOT NULL CHECK (status IN ('candidate', 'approved', 'quarantined', 'rejected')),
    status_reason text NOT NULL DEFAULT '',
    split         text NOT NULL CHECK (split IN ('train', 'valid', 'benchmark')),
    system        text NOT NULL DEFAULT '',
    input         text NOT NULL,
    output        text NOT NULL,
    model         text NOT NULL DEFAULT '',
    cycles        integer NOT NULL DEFAULT 0,
    checks        text NOT NULL DEFAULT '',
    review        text NOT NULL DEFAULT '',
    content_hash  text NOT NULL UNIQUE,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX examples_status_idx ON examples (status, split);
CREATE INDEX examples_project_idx ON examples (project_id, created_at DESC);

CREATE TABLE failures (
    id               uuid PRIMARY KEY,
    project_id       uuid NOT NULL,
    module           text NOT NULL,
    operation        text NOT NULL DEFAULT '',
    task_id          text NOT NULL DEFAULT '',
    base_commit      text NOT NULL DEFAULT '',
    model_version_id uuid,
    input            text NOT NULL,
    output           text NOT NULL,
    errors           text NOT NULL DEFAULT '',
    corrected_by     uuid REFERENCES examples (id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX failures_project_idx ON failures (project_id, created_at DESC);

CREATE TABLE datasets (
    id           uuid PRIMARY KEY,
    seq          integer NOT NULL UNIQUE,
    example_ids  uuid[] NOT NULL,
    train        integer NOT NULL,
    valid        integer NOT NULL,
    benchmark    integer NOT NULL,
    hash         text NOT NULL,
    projects     uuid[] NOT NULL,
    requested_by text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE model_versions (
    id           uuid PRIMARY KEY,
    seq          integer NOT NULL UNIQUE,
    dataset_id   uuid NOT NULL REFERENCES datasets (id),
    base_model   text NOT NULL,
    trained      boolean NOT NULL,
    hyperparams  jsonb NOT NULL DEFAULT '{}'::jsonb,
    seed         bigint NOT NULL DEFAULT 0,
    adapter_path text NOT NULL DEFAULT '',
    mlx_version  text NOT NULL DEFAULT '',
    status       text NOT NULL CHECK (status IN ('training', 'evaluating', 'evaluated', 'active',
                     'retired', 'failed')),
    error        text NOT NULL DEFAULT '',
    metrics      jsonb NOT NULL DEFAULT '{}'::jsonb,
    requested_by text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now(),
    activated_at timestamptz
);

-- Una sola versión activa.
CREATE UNIQUE INDEX model_versions_one_active_idx ON model_versions ((true)) WHERE status = 'active';

CREATE TABLE jobs (
    id               uuid PRIMARY KEY,
    kind             text NOT NULL CHECK (kind IN ('train', 'evaluate', 'serve', 'teacher')),
    status           text NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
    model_version_id uuid REFERENCES model_versions (id) ON DELETE CASCADE,
    payload          jsonb NOT NULL DEFAULT '{}'::jsonb,
    result           jsonb NOT NULL DEFAULT '{}'::jsonb,
    error            text NOT NULL DEFAULT '',
    worker           text NOT NULL DEFAULT '',
    created_at       timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz,
    finished_at      timestamptz
);

CREATE INDEX jobs_queue_idx ON jobs (kind, created_at) WHERE status = 'queued';
