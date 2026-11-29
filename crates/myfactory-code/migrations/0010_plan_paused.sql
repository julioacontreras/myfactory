-- Pausar un plan en marcha: no se despachan más tareas suyas (las que están
-- en marcha terminan) hasta que se reanuda. La cola se queda como estaba.
ALTER TABLE plans DROP CONSTRAINT plans_status_check;
ALTER TABLE plans ADD CONSTRAINT plans_status_check CHECK (status IN ('planning', 'proposed',
    'running', 'paused', 'done', 'failed'));
