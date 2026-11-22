-- Puerto de cada módulo, según su tipo: los frontend empiezan en 9000, las
-- api en 7000 y los servicios internos en 6000. Se asigna al crearlo (el
-- siguiente libre de su tipo en el proyecto) y no se repite en el proyecto.
ALTER TABLE modules ADD COLUMN port integer;

UPDATE modules m SET port = n.port
FROM (
    SELECT id,
           CASE kind WHEN 'frontend' THEN 9000 WHEN 'api' THEN 7000 ELSE 6000 END
             + row_number() OVER (PARTITION BY project_id, kind ORDER BY id) - 1 AS port
    FROM modules
) n
WHERE m.id = n.id;

ALTER TABLE modules ALTER COLUMN port SET NOT NULL;
ALTER TABLE modules ADD CONSTRAINT modules_port_unique UNIQUE (project_id, port);
