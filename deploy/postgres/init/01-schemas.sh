#!/bin/sh
# Crea un rol y un esquema por servicio. Cada servicio solo puede leer y
# escribir su propio esquema, y su search_path apunta a él, así sus
# migraciones (y la tabla _sqlx_migrations) quedan dentro.
# Las contraseñas llegan por variables de entorno del Docker Compose.
#
# Postgres lo ejecuta en el primer arranque. Es idempotente: con un volumen ya
# creado, para añadir los servicios nuevos se ejecuta a mano:
#   docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh
set -eu

create_service() {
  role="$1"
  schema="$2"
  password="$3"
  psql -v ON_ERROR_STOP=1 --username "${POSTGRES_USER:-postgres}" --dbname "${POSTGRES_DB:-myfactory}" \
    -v role="$role" -v schema="$schema" -v password="$password" <<'SQL'
SELECT format('CREATE ROLE %I LOGIN PASSWORD %L', :'role', :'password')
  WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = :'role') \gexec
SELECT format('CREATE SCHEMA %I AUTHORIZATION %I', :'schema', :'role')
  WHERE NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = :'schema') \gexec
ALTER ROLE :"role" SET search_path = :"schema";
REVOKE ALL ON SCHEMA public FROM :"role";
SQL
}

create_service myfactory_memory   memory   "${MEMORY_DB_PASSWORD:?falta MEMORY_DB_PASSWORD}"
create_service myfactory_tracking tracking "${TRACKING_DB_PASSWORD:?falta TRACKING_DB_PASSWORD}"
create_service myfactory_analyzer analyzer "${ANALYZER_DB_PASSWORD:?falta ANALYZER_DB_PASSWORD}"
create_service myfactory_code     code     "${CODE_DB_PASSWORD:?falta CODE_DB_PASSWORD}"
create_service myfactory_ship     ship     "${SHIP_DB_PASSWORD:?falta SHIP_DB_PASSWORD}"
create_service myfactory_ticket   ticket   "${TICKET_DB_PASSWORD:?falta TICKET_DB_PASSWORD}"
create_service myfactory_validation validation "${VALIDATION_DB_PASSWORD:?falta VALIDATION_DB_PASSWORD}"
create_service myfactory_logs     logs     "${LOGS_DB_PASSWORD:?falta LOGS_DB_PASSWORD}"
create_service myfactory_distill  distill  "${DISTILL_DB_PASSWORD:?falta DISTILL_DB_PASSWORD}"
