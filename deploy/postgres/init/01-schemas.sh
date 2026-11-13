#!/bin/sh
# Crea un rol y un esquema por servicio en el primer arranque de Postgres.
# Cada servicio solo puede leer y escribir su propio esquema, y su search_path
# apunta a él, así sus migraciones (y la tabla _sqlx_migrations) quedan dentro.
# Las contraseñas llegan por variables de entorno del Docker Compose.
set -eu

create_service() {
  role="$1"
  schema="$2"
  password="$3"
  psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
    -v role="$role" -v schema="$schema" -v password="$password" <<'SQL'
CREATE ROLE :"role" LOGIN PASSWORD :'password';
CREATE SCHEMA :"schema" AUTHORIZATION :"role";
ALTER ROLE :"role" SET search_path = :"schema";
REVOKE ALL ON SCHEMA public FROM :"role";
SQL
}

create_service myfactory_memory   memory   "${MEMORY_DB_PASSWORD:?falta MEMORY_DB_PASSWORD}"
create_service myfactory_tracking tracking "${TRACKING_DB_PASSWORD:?falta TRACKING_DB_PASSWORD}"
