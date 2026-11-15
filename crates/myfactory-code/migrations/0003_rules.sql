-- Copias al crear el plan: el tipo del módulo (fija el stack del código) y
-- el commit de sus reglas aprobadas ('' si el módulo no se escribe desde
-- reglas). Con reglas, el código se escribe desde cero a partir de ellas.
ALTER TABLE plans ADD COLUMN module_kind text NOT NULL DEFAULT '';
ALTER TABLE plans ADD COLUMN rules_commit text NOT NULL DEFAULT '';
