-- Esquema de myfactory-logs: los logs de los módulos de los proyectos.
-- Se ejecuta con el search_path del rol myfactory_logs (esquema logs).

CREATE TABLE log_lines (
    -- Creciente: TailLogs reanuda desde el último id recibido.
    id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id   uuid NOT NULL,
    module_id    uuid,
    module       text NOT NULL DEFAULT '',
    source       text NOT NULL CHECK (source IN ('validation', 'deploy')),
    source_id    text NOT NULL DEFAULT '',
    container    text NOT NULL DEFAULT '',
    ts           timestamptz NOT NULL,
    level        text NOT NULL,
    tracking_id  text,
    operation    text,
    message      text NOT NULL DEFAULT '',
    fields       jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Hash de la línea tal cual: la misma línea traída dos veces no se repite.
    line_hash    text NOT NULL,
    received_at  timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX log_lines_dedup_idx
    ON log_lines (project_id, source, source_id, container, ts, line_hash);
CREATE INDEX log_lines_module_idx ON log_lines (project_id, module_id, id DESC);
CREATE INDEX log_lines_tracking_idx ON log_lines (project_id, tracking_id, ts)
    WHERE tracking_id IS NOT NULL;
CREATE INDEX log_lines_ts_idx ON log_lines (ts);

-- Recogida de los logs de un módulo desplegado (por myfactory-ship).
CREATE TABLE collections (
    project_id  uuid NOT NULL,
    module_id   uuid NOT NULL,
    module      text NOT NULL DEFAULT '',
    enabled     boolean NOT NULL DEFAULT true,
    -- Hasta dónde se ha traído (la marca más reciente guardada).
    last_ts     timestamptz,
    last_fetch  timestamptz,
    last_error  text NOT NULL DEFAULT '',
    PRIMARY KEY (project_id, module_id)
);
