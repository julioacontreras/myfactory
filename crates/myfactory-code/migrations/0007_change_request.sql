-- Cambios pedidos con un prompt: el planificador trabaja sobre el código que
-- ya tiene el módulo en vez de sobre su plan completo.
-- '' = el plan completo del módulo.
ALTER TABLE plans ADD COLUMN request text NOT NULL DEFAULT '';
