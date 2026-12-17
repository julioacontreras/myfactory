-- External: quien resolvía la task terminó bien y dejó el commit en `branch`,
-- pero no se pudo subir o desplegar. «Reintentar» solo repite esa parte.
ALTER TABLE board_tasks ADD COLUMN ship_pending boolean NOT NULL DEFAULT false;
