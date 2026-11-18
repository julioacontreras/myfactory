-- Tokens de cada extracción: con la suscripción el coste es 0, así que lo
-- que se muestra es lo que se ha usado. Leídos = entrada + caché.
ALTER TABLE rules_extractions
    ADD COLUMN tokens_read    bigint NOT NULL DEFAULT 0,
    ADD COLUMN tokens_written bigint NOT NULL DEFAULT 0;
