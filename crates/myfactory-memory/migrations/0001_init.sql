-- Esquema de myfactory-memory: proyectos, valores del proyecto y worktrees.
-- Se ejecuta con el search_path del rol myfactory_memory (esquema memory).

CREATE TABLE projects (
    id              uuid PRIMARY KEY,
    name            text NOT NULL UNIQUE,
    workspace_path  text NOT NULL,
    graph_database  text NOT NULL UNIQUE,
    analysis        jsonb,
    plan_markdown   text,
    -- Solo lo que el proyecto cambia respecto a los valores por defecto.
    llm_settings    jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Valores del proyecto. Si is_secret, value es el texto cifrado tal como llegó:
-- myfactory-memory no tiene la clave y nunca lo descifra.
CREATE TABLE project_values (
    project_id   uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name         text NOT NULL,
    is_secret    boolean NOT NULL,
    value        bytea NOT NULL,
    destination  text NOT NULL DEFAULT '',
    environment  text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name)
);

-- Registro de worktrees entregados, con caducidad, para borrar los abandonados.
CREATE TABLE worktrees (
    id           uuid PRIMARY KEY,
    project_id   uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    mode         text NOT NULL CHECK (mode IN ('read', 'write')),
    path         text NOT NULL UNIQUE,
    branch       text,
    base_commit  text NOT NULL,
    holder       text NOT NULL,
    job_id       text,
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    released_at  timestamptz,
    CHECK ((mode = 'write') = (branch IS NOT NULL))
);

-- Worktrees vivos, para el barrido de caducados.
CREATE INDEX worktrees_active_expires_idx
    ON worktrees (expires_at)
    WHERE released_at IS NULL;

CREATE INDEX worktrees_project_idx ON worktrees (project_id);
