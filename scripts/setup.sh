#!/bin/sh
# Prepara MyFactory para Docker Compose la primera vez:
# - .env con contraseñas aleatorias (si no existe; si existe, añade las que
#   falten de servicios nuevos);
# - las imágenes del sandbox de myfactory-code (el proxy no deja descargarlas).
# - secrets/age.key y secrets/age.pub (si no existen).
# - secrets/connectors/age.key, la clave de los conectores (si no existe).
# No sobrescribe nada que ya exista.
set -eu
cd "$(dirname "$0")/.."

pw() { LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32; }
if [ ! -f .env ]; then
  (
    umask 077
    {
      echo "POSTGRES_PASSWORD=$(pw)"
      echo "MEMORY_DB_PASSWORD=$(pw)"
      echo "TRACKING_DB_PASSWORD=$(pw)"
      echo "ANALYZER_DB_PASSWORD=$(pw)"
      echo "CODE_DB_PASSWORD=$(pw)"
      echo "SHIP_DB_PASSWORD=$(pw)"
      echo "TICKET_DB_PASSWORD=$(pw)"
      echo "VALIDATION_DB_PASSWORD=$(pw)"
      echo "LOGS_DB_PASSWORD=$(pw)"
      echo "DISTILL_DB_PASSWORD=$(pw)"
      echo "MYFACTORY_PORT=8080"
    } > .env
  )
  echo ".env creado con contraseñas aleatorias"
else
  echo ".env ya existe: no se cambian sus valores"
  # Servicios añadidos después de crear el .env.
  for var in ANALYZER_DB_PASSWORD CODE_DB_PASSWORD SHIP_DB_PASSWORD TICKET_DB_PASSWORD VALIDATION_DB_PASSWORD LOGS_DB_PASSWORD DISTILL_DB_PASSWORD; do
    if ! grep -q "^$var=" .env; then
      echo "$var=$(pw)" >> .env
      echo "  añadida $var. Si Postgres ya tenía datos, crea el rol con:"
      echo "  docker compose up -d postgres && docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh"
    fi
  done
fi

if [ ! -f secrets/age.pub ]; then
  mkdir -p secrets
  if command -v cargo >/dev/null 2>&1; then
    cargo run -q -p myfactory-api -- keygen secrets
  else
    docker compose build myfactory-api
    docker compose run --rm --no-deps --user "$(id -u):$(id -g)" \
      -v "$PWD/secrets:/out" --entrypoint /usr/local/bin/app myfactory-api keygen /out
  fi
  # La pública la lee el contenedor (otro usuario): debe ser legible.
  chmod 644 secrets/age.pub
else
  echo "secrets/age.pub ya existe: no se toca"
fi

# Clave de los conectores del área de migración (solo myfactory-memory).
if [ ! -f secrets/connectors/age.key ]; then
  mkdir -p secrets/connectors
  if command -v cargo >/dev/null 2>&1; then
    cargo run -q -p myfactory-api -- keygen secrets/connectors
  else
    docker compose build myfactory-api
    docker compose run --rm --no-deps --user "$(id -u):$(id -g)" \
      -v "$PWD/secrets/connectors:/out" --entrypoint /usr/local/bin/app myfactory-api keygen /out
  fi
else
  echo "secrets/connectors/age.key ya existe: no se toca"
fi

# La clave de Claude va en CLAUDE_KEY del .env (Compose la pasa como secreto).
if ! grep -q '^CLAUDE_KEY=.' .env 2>/dev/null; then
  grep -q '^CLAUDE_KEY=' .env 2>/dev/null || echo "CLAUDE_KEY=" >> .env
  echo "Pon la clave de API de Claude en CLAUDE_KEY del .env"
fi

# Imágenes del sandbox: myfactory-sandbox-proxy no permite descargarlas.
for image in node:22-bookworm-slim python:3.12-slim-bookworm golang:1.25-bookworm rust:1-slim-bookworm postgres:17-alpine; do
  docker image inspect "$image" >/dev/null 2>&1 || docker pull "$image"
done

echo "Listo. Arranca con: docker compose up -d --build"
