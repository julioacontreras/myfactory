-- Hechos (facts/v1) de cada parte detectada en un análisis: lo que dice el
-- AST, en un formato común a todos los lenguajes. Es la entrada de la
-- extracción de reglas de los módulos que salen de esa parte.
CREATE TABLE facts (
    analysis_id  uuid NOT NULL REFERENCES analyses (id) ON DELETE CASCADE,
    -- Carpeta de la parte, relativa a la carpeta analizada ('' = toda).
    part_path    text NOT NULL,
    -- Carpeta de la parte en el repositorio (legacy/<importación>/<parte>).
    source_path  text NOT NULL,
    -- {"version": "facts/v1", "truncated": bool, "facts": [...]}, con las
    -- rutas relativas al repositorio.
    facts        jsonb NOT NULL,
    -- Cuántos hay de cada tipo, para no leer el JSON entero.
    counts       jsonb NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (analysis_id, part_path)
);
