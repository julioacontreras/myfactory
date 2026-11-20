-- Copia de pg_dump con datos de una base de datos del legacy, guardada fuera
-- de git (<workspaces>/data/<proyecto>/databases/<nombre>.dump) para validar
-- los servicios con los datos reales. 0 = no hay copia.
ALTER TABLE databases ADD COLUMN dump_bytes bigint NOT NULL DEFAULT 0;
