-- Ciclos programador → verificador que puede gastar cada tarea, elegidos al
-- aprobarla. 0 = el límite del proyecto (cycles_per_task).
ALTER TABLE tasks ADD COLUMN max_cycles integer NOT NULL DEFAULT 0;
