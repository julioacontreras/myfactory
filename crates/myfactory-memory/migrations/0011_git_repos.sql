-- Repositorios git de los que se trae el código legacy de un proyecto: cada
-- uno se copia (sin historial) en legacy/<nombre>/, como un zip importado.
-- El token va cifrado con la clave de conectores (solo myfactory-memory la
-- tiene) y no sale nunca: se enseña token_hint.
CREATE TABLE git_repos (
    project_id   uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name         text NOT NULL,
    url          text NOT NULL,
    branch       text NOT NULL DEFAULT '',
    username     text NOT NULL DEFAULT '',
    token_enc    bytea,
    token_hint   text NOT NULL DEFAULT '',
    -- Commit del remoto que se trajo la última vez, y el del workspace.
    last_commit  text NOT NULL DEFAULT '',
    import_commit text NOT NULL DEFAULT '',
    last_ok_at   timestamptz,
    last_error   text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name)
);
