<p align="center"><img src="branding/logo.png" alt="MyFactory" width="360"></p>

Fábrica de software: analiza código existente, planifica, genera código con agentes y lo publica.

## Estado

Fase 1 terminada: `myfactory-memory`, `myfactory-tracking`, `myfactory-api` y el frontend, con Docker Compose.
Fase 2 terminada: `myfactory-analyzer` con el análisis estático, el grafo de `legacy/`, las vulnerabilidades (Trivy), el informe de auditoría en PDF (Typst) y un borrador de plan.

| Pieza | Qué hace |
|---|---|
| `crates/myfactory-memory` | Proyectos, workspace git (worktrees, integración, rollback), valores y secretos cifrados, grafo en MyGraph |
| `crates/myfactory-tracking` | Registro de los pasos de todos los servicios y progreso en vivo |
| `crates/myfactory-analyzer` | Cola de análisis del código importado en `legacy/`: lenguajes, módulos y arquitectura, símbolos e imports (tree-sitter), endpoints, código duplicado, accesibilidad y dependencias; vulnerabilidades con Trivy, informe PDF con Typst y borrador de plan; envía el grafo a `myfactory-memory` |
| `crates/myfactory-api` | API REST (axum) para el frontend, con OpenAPI en `/api/openapi.json` y progreso por SSE |
| `crates/myfactory-proto`, `crates/myfactory-rpc` | Contratos gRPC (`proto/`) y utilidades comunes de gRPC sobre UDS |
| `frontend` | Vite, React y Tailwind, con el estilo de la familia MyGraph |

## Arrancar con Docker

```sh
./scripts/setup.sh            # .env con contraseñas aleatorias y claves age en secrets/
docker compose up -d --build
```

La aplicación queda en <http://127.0.0.1:8080>. No hay autenticación: el puerto solo escucha en `127.0.0.1`.

## Desarrollo

```sh
# Postgres y MyGraph para las pruebas
docker run -d --name mf-pg-test -e POSTGRES_PASSWORD=admin -e POSTGRES_DB=myfactory -p 127.0.0.1:55432:5432 postgres:17
docker run -d --name mf-graph-test -p 127.0.0.1:56660:6660 julioacontreras/mygraph:0.4.0

# Rust: las pruebas de integración se saltan sin estas variables
export TEST_DATABASE_URL=postgres://postgres:admin@127.0.0.1:55432/myfactory
export TEST_MYGRAPH_ADDR=127.0.0.1:56660
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Frontend (con la API en 127.0.0.1:8000)
cd frontend && npm install && npm run dev
npm run gen:api    # regenera los tipos a partir del OpenAPI de myfactory-api
npm test
```

## Branding

Logotipo en [branding/](branding/): una fábrica dibujada como un grafo, con los colores y la tipografía de [MyGraph](https://julioacontreras.github.io/my-graph/).
