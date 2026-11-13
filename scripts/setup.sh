#!/bin/sh
# Prepara MyFactory para Docker Compose la primera vez:
# - .env con contraseñas aleatorias (si no existe; si existe, añade las que
#   falten de servicios nuevos);
# - secrets/age.key y secrets/age.pub (si no existen).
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
      echo "MYFACTORY_PORT=8080"
    } > .env
  )
  echo ".env creado con contraseñas aleatorias"
else
  echo ".env ya existe: no se cambian sus valores"
  # Servicios añadidos después de crear el .env.
  for var in ANALYZER_DB_PASSWORD; do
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

echo "Listo. Arranca con: docker compose up -d --build"
