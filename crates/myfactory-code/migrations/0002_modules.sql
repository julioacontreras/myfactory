-- Cada plan de generación es de un módulo del proyecto. Sus tareas solo
-- escriben dentro de la carpeta del módulo.
-- NULL / '' en los planes anteriores a los módulos.
ALTER TABLE plans ADD COLUMN module_id uuid;
ALTER TABLE plans ADD COLUMN module_name text NOT NULL DEFAULT '';
-- Copia al empezar: la parte del análisis del módulo.
ALTER TABLE plans ADD COLUMN module_analysis jsonb;

CREATE INDEX plans_module_idx ON plans (module_id, created_at DESC) WHERE module_id IS NOT NULL;

-- Un solo plan planificándose por módulo.
DROP INDEX plans_one_planning_idx;
CREATE UNIQUE INDEX plans_one_planning_idx ON plans (module_id) WHERE status = 'planning';
