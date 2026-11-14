-- Sincronización desde Jira: los cambios de estado que hace una persona en
-- Jira llegan a myfactory-code.

-- Última categoría de estado de Jira que conoce MyFactory (new,
-- indeterminate o done): la que puso él o la última que leyó. Si Jira dice
-- otra, la ha cambiado una persona.
ALTER TABLE tickets ADD COLUMN category text NOT NULL DEFAULT 'new';

-- Si se sigue consultando en Jira. Deja de seguirse cuando la tarea se
-- integra, cuando se borra el ticket o cuando el plan ya no existe.
ALTER TABLE tickets ADD COLUMN watch boolean NOT NULL DEFAULT true;

-- deleted: el ticket se borró en Jira.
ALTER TABLE tickets DROP CONSTRAINT tickets_state_check;
ALTER TABLE tickets ADD CONSTRAINT tickets_state_check
    CHECK (state IN ('pending', 'created', 'failed', 'deleted'));

CREATE INDEX tickets_watch_idx ON tickets (project_id) WHERE watch AND state = 'created';
