-- Aprobación de las reglas de un módulo (<módulo>/rules/). El código nuevo
-- se escribe desde las reglas aprobadas; si rules/ cambia después, la
-- aprobación se quita y hay que volver a aprobar.
ALTER TABLE modules ADD COLUMN rules_commit text NOT NULL DEFAULT '';
ALTER TABLE modules ADD COLUMN rules_approved_by text NOT NULL DEFAULT '';
ALTER TABLE modules ADD COLUMN rules_approved_at timestamptz;
