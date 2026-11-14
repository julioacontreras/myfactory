-- Volver a una release anterior: el despliegue repite la release de otro
-- despliegue correcto, sin subir nada.
ALTER TABLE deploys ADD COLUMN rollback_of uuid REFERENCES deploys (id);

-- Nombres de las variables de entorno de cada módulo en ese despliegue
-- (nunca los valores).
ALTER TABLE deploys ADD COLUMN env jsonb NOT NULL DEFAULT '{}'::jsonb;
