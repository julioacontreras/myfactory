-- Área de migración: los conectores (las bases de datos legacy y las de los
-- servicios, con su URL cifrada) y el enlace de las tablas y columnas legacy
-- con los términos y atributos de cada servicio. El enlace vive aquí (antes,
-- databases/<nombre>/link.json): se reutiliza cada vez que se regenera la
-- migración, y un servicio puede recibir tablas de varias BD legacy.

-- Una conexión a una base de datos. `legacy`: su nombre es el de la fila en
-- `databases` que se lee de ella. `service`: la BD de un módulo (una por
-- módulo). La URL va cifrada con age (clave de conectores, solo en
-- myfactory-memory); `url_hint` es lo que se enseña: usuario@host:puerto/bd.
CREATE TABLE db_connectors (
    project_id  uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name        text NOT NULL,
    kind        text NOT NULL CHECK (kind IN ('legacy', 'service')),
    module      text NOT NULL DEFAULT '',
    url_enc     bytea NOT NULL,
    url_hint    text NOT NULL DEFAULT '',
    last_ok_at  timestamptz,
    last_error  text NOT NULL DEFAULT '',
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name),
    CHECK ((kind = 'service') = (module <> ''))
);
CREATE UNIQUE INDEX db_connectors_one_per_module
    ON db_connectors (project_id, module) WHERE kind = 'service';

-- Una tabla legacy (de la BD `legacy_db`) → un término del módulo `module`.
CREATE TABLE migration_table_links (
    id            uuid PRIMARY KEY,
    project_id    uuid NOT NULL,
    legacy_db     text NOT NULL,
    legacy_table  text NOT NULL,
    module        text NOT NULL,
    term          text NOT NULL,
    set_by        text NOT NULL,
    confidence    text NOT NULL CHECK (confidence IN ('high', 'medium', 'low')),
    reason        text NOT NULL DEFAULT '',
    updated_by    text NOT NULL DEFAULT '',
    updated_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, legacy_db, legacy_table),
    UNIQUE (project_id, module, term),
    FOREIGN KEY (project_id, legacy_db) REFERENCES databases (project_id, name) ON DELETE CASCADE
);
CREATE INDEX migration_table_links_module ON migration_table_links (project_id, module);

-- Una columna legacy → un atributo del término.
CREATE TABLE migration_column_links (
    table_link_id  uuid NOT NULL REFERENCES migration_table_links(id) ON DELETE CASCADE,
    legacy_column  text NOT NULL,
    attribute      text NOT NULL,
    set_by         text NOT NULL,
    reason         text NOT NULL DEFAULT '',
    PRIMARY KEY (table_link_id, legacy_column),
    UNIQUE (table_link_id, attribute)
);

-- Tablas legacy revisadas que no tienen término, con el motivo.
CREATE TABLE migration_unlinked (
    project_id    uuid NOT NULL,
    legacy_db     text NOT NULL,
    legacy_table  text NOT NULL,
    module        text NOT NULL DEFAULT '',
    reason        text NOT NULL DEFAULT '',
    PRIMARY KEY (project_id, legacy_db, legacy_table),
    FOREIGN KEY (project_id, legacy_db) REFERENCES databases (project_id, name) ON DELETE CASCADE
);
