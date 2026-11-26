-- El schema de una base de datos también puede venir del editor visual
-- (pestaña Edit del área Database).
ALTER TABLE databases DROP CONSTRAINT databases_source_check;
ALTER TABLE databases ADD CONSTRAINT databases_source_check
    CHECK (source IN ('upload', 'legacy', 'connection', 'editor'));
