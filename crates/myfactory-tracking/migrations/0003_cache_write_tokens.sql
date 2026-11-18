-- Tokens escritos en la caché: con ellos, los tokens leídos de un paso son
-- entrada + caché leída + caché escrita, igual que en cada servicio.
ALTER TABLE steps ADD COLUMN llm_cache_write_tokens bigint;
