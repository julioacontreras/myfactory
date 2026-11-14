-- Módulo del proyecto al que pertenece el paso (NULL si es del proyecto).
ALTER TABLE steps ADD COLUMN module_id uuid;

CREATE INDEX steps_module_idx ON steps (module_id, id DESC) WHERE module_id IS NOT NULL;
