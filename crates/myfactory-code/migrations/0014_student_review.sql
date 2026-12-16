-- Modo supervisado del Student: lo que el verificador le aprueba no se
-- integra solo, espera en 'awaiting_review' a que una persona lo mire.
ALTER TABLE tasks DROP CONSTRAINT tasks_status_check;
ALTER TABLE tasks ADD CONSTRAINT tasks_status_check CHECK (status IN ('proposed', 'queued',
    'running', 'verifying', 'integrated', 'blocked', 'failed', 'cancelled', 'skipped', 'split',
    'awaiting_review'));
-- El trabajo del Student que espera (o esperó) revisión: el fichero que
-- escribió, su diff, el veredicto del revisor y la decisión de la persona
-- ('' mientras espera, 'approved' o 'rejected'). NULL si no hubo.
ALTER TABLE tasks ADD COLUMN student_review jsonb;
