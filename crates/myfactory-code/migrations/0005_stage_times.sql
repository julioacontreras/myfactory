-- Dónde se va el tiempo: cuánto tardó la planificación de cada plan y,
-- en cada tarea, cada etapa sumando todos sus ciclos (milisegundos).
ALTER TABLE plans ADD COLUMN planning_ms bigint NOT NULL DEFAULT 0;
ALTER TABLE tasks
    ADD COLUMN program_ms   bigint NOT NULL DEFAULT 0,
    ADD COLUMN checks_ms    bigint NOT NULL DEFAULT 0,
    ADD COLUMN review_ms    bigint NOT NULL DEFAULT 0,
    ADD COLUMN integrate_ms bigint NOT NULL DEFAULT 0;
