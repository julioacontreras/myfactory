-- Bases de datos del legacy: el schema de una BD grande (databases/<nombre>/
-- schema.sql en el workspace) y la aprobación de su reparto por servicio
-- (databases/<nombre>/split.json). Los ficheros están en git; aquí solo lo
-- que no es contenido.
CREATE TABLE databases (
    project_id     uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name           text NOT NULL,
    source         text NOT NULL DEFAULT 'upload' CHECK (source IN ('upload', 'legacy', 'connection')),
    tables         integer NOT NULL DEFAULT 0,
    schema_commit  text NOT NULL DEFAULT '',
    split_commit   text NOT NULL DEFAULT '',
    approved_by    text NOT NULL DEFAULT '',
    approved_at    timestamptz,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name)
);
