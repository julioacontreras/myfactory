-- Cada análisis es de una carpeta del workspace: una importación
-- (legacy/<importación>) o la carpeta de un módulo.
ALTER TABLE analyses ADD COLUMN root text NOT NULL DEFAULT 'legacy';

-- Un único análisis pendiente o en marcha por carpeta.
DROP INDEX analyses_one_active_idx;
CREATE UNIQUE INDEX analyses_one_active_idx ON analyses (project_id, root)
    WHERE status IN ('queued', 'running');
