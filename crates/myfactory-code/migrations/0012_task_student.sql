-- El Student (modelo local) programó al menos un ciclo de la tarea. Si su
-- perfil final no es local, la terminó Claude tras subir de perfil.
ALTER TABLE tasks ADD COLUMN student_tried boolean NOT NULL DEFAULT false;
