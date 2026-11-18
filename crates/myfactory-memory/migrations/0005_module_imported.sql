-- Módulo importado: su carpeta empieza con una copia de su código de legacy/
-- y se queda con ese código (sin reglas ni código generado). Solo se prepara
-- su despliegue.
ALTER TABLE modules ADD COLUMN imported boolean NOT NULL DEFAULT false;
