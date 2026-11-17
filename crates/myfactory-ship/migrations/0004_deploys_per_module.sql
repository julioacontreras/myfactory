-- Cada módulo se despliega por separado: su compose, sus releases y su
-- rollback en el servidor. Se pueden pedir varios a la vez, pero en el mismo
-- proyecto se ejecutan de uno en uno (comparten servidor y pasarela).
ALTER TABLE deploys ADD COLUMN module_id uuid;
ALTER TABLE deploys ADD COLUMN module text NOT NULL DEFAULT '';
DROP INDEX IF EXISTS deploys_one_active_idx;
CREATE UNIQUE INDEX deploys_one_active_idx ON deploys (module_id)
    WHERE status IN ('queued', 'running');
CREATE INDEX deploys_module_idx ON deploys (module_id, created_at DESC);
