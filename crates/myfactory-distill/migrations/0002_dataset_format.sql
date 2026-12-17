-- Patch Student (docs/patch-student.md): un dataset es de ficheros enteros
-- (`file`) o de una función por ejemplo (`fn`).
ALTER TABLE datasets ADD COLUMN format text NOT NULL DEFAULT 'file';
