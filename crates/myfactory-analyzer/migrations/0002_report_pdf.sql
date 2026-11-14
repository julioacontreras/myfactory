-- Informe de auditoría en PDF de cada análisis (NULL si no se pudo generar).
ALTER TABLE analyses ADD COLUMN pdf bytea;
