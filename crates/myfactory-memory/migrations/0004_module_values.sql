-- Valores con ámbito: del proyecto (module_id NULL, compartidos por todos sus
-- módulos) o de un módulo (sus variables de entorno, que mandan sobre las
-- compartidas). Cada módulo se despliega por separado con las suyas.
ALTER TABLE project_values
    ADD COLUMN module_id uuid REFERENCES modules (id) ON DELETE CASCADE;
ALTER TABLE project_values DROP CONSTRAINT project_values_pkey;
ALTER TABLE project_values
    ADD CONSTRAINT project_values_scope_name UNIQUE NULLS NOT DISTINCT (project_id, module_id, name);
CREATE INDEX project_values_module_idx ON project_values (module_id) WHERE module_id IS NOT NULL;

-- Las variables que hasta ahora iban en el proyecto como `<módulo>.<VAR>`
-- pasan a su módulo como `<VAR>` (si el módulo no tiene ya una con ese nombre).
UPDATE project_values v
SET module_id = m.id,
    name = substr(v.name, length(m.name) + 2),
    updated_at = now()
FROM modules m
WHERE m.project_id = v.project_id
  AND v.module_id IS NULL
  AND left(v.name, length(m.name) + 1) = m.name || '.'
  AND length(v.name) > length(m.name) + 1
  AND NOT EXISTS (
      SELECT 1 FROM project_values x
      WHERE x.project_id = v.project_id AND x.module_id = m.id
        AND x.name = substr(v.name, length(m.name) + 2)
  );
