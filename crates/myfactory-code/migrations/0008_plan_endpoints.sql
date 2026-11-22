-- Endpoints de un módulo api elegidos en el paso Plan (rules/endpoints.json)
-- cuando se planificó. Los de los planes en marcha o terminados son los ya
-- implementados: el plan siguiente solo planifica los que faltan.
ALTER TABLE plans ADD COLUMN endpoints text[] NOT NULL DEFAULT '{}';
