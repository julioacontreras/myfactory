-- Desde cuándo espera recursos (disco o memoria) una tarea de la cola: la
-- salud de la fábrica avisa si lleva demasiado.
ALTER TABLE tasks ADD COLUMN waiting_since timestamptz;
