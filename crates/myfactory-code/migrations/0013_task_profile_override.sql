-- Perfil elegido a mano para programar la tarea (vacío = el que toca por su
-- complejidad en los ajustes del proyecto).
ALTER TABLE tasks ADD COLUMN profile_override text NOT NULL DEFAULT '';
