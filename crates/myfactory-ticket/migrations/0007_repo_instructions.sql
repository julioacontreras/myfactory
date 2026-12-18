-- Instrucciones por repositorio: el runner las añade al prompt de Claude Code
-- cuando la task trabaja en ese repositorio (p. ej. «no admite push: abre un PR»).
CREATE TABLE repo_instructions (
    project_id   uuid        NOT NULL,
    repo         text        NOT NULL,
    instructions text        NOT NULL,
    updated_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, repo)
);
