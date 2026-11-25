-- Quebrar una tarea: la IA la divide en subtareas más pequeñas que la
-- sustituyen en el plan. La original queda en 'split'.
ALTER TABLE tasks DROP CONSTRAINT tasks_status_check;
ALTER TABLE tasks ADD CONSTRAINT tasks_status_check CHECK (status IN ('proposed', 'queued',
    'running', 'verifying', 'integrated', 'blocked', 'failed', 'cancelled', 'skipped', 'split'));
-- Pedida y pendiente: no se despacha y el runner la quiebra cuando está parada.
ALTER TABLE tasks ADD COLUMN split_requested boolean NOT NULL DEFAULT false;
-- Indicación opcional de la persona sobre cómo quebrarla.
ALTER TABLE tasks ADD COLUMN split_hint text NOT NULL DEFAULT '';
-- seq de la tarea de la que sale (si es una subtarea).
ALTER TABLE tasks ADD COLUMN split_from integer;
