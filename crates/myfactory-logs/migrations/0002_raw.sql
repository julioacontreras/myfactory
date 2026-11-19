-- La línea tal cual llegó: el subcomando `export` la devuelve así para que
-- MyFactory la guarde igual que si la hubiera leído de Docker (mismo hash,
-- sin repetidas). Las anteriores no la tienen.
ALTER TABLE log_lines ADD COLUMN raw text;
