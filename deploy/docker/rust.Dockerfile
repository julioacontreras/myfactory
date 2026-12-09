# syntax=docker/dockerfile:1.7
# Imágenes de los servicios en Rust. Una sola etapa compila todo el workspace
# y cada servicio es un target con solo su binario:
#   docker build -f deploy/docker/rust.Dockerfile --target myfactory-memory .

ARG RUST_VERSION=1

# --- compilación -------------------------------------------------------------
FROM rust:${RUST_VERSION}-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
        -p myfactory-tracking -p myfactory-memory -p myfactory-api -p myfactory-analyzer \
        -p myfactory-code -p myfactory-sandbox-proxy -p myfactory-ship -p myfactory-ticket \
        -p myfactory-validation -p myfactory-logs -p myfactory-distill \
 && mkdir -p /out \
 && cp target/release/myfactory-tracking target/release/myfactory-memory \
       target/release/myfactory-api target/release/myfactory-analyzer \
       target/release/myfactory-code target/release/myfactory-sandbox-proxy \
       target/release/myfactory-ship target/release/myfactory-ticket \
       target/release/myfactory-validation target/release/myfactory-logs \
       target/release/myfactory-distill /out/

# --- Claude Code --------------------------------------------------------------
# El binario oficial, para la IA con la suscripción (LLM_PROVIDER=claude-code):
# lo ejecutan analyzer, code y ship con `claude -p`.
FROM debian:bookworm-slim AS claude-cli
ARG CLAUDE_CODE_VERSION=2.1.325
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL https://claude.ai/install.sh | bash -s ${CLAUDE_CODE_VERSION} \
 && cp -L /root/.local/bin/claude /usr/local/bin/claude \
 && /usr/local/bin/claude --version

# --- base de ejecución -------------------------------------------------------
# Mismo usuario (UID 10001) en todos los contenedores, para no tener problemas
# de propietario en los volúmenes compartidos. Las carpetas de los volúmenes
# se crean aquí con ese propietario: Docker las copia al volumen nuevo.
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd -g 10001 myfactory \
 && useradd -u 10001 -g 10001 -M -d /nonexistent -s /usr/sbin/nologin myfactory \
 && mkdir -p /run/myfactory /workspaces \
 && chown myfactory:myfactory /run/myfactory /workspaces
ENV SOCKET_DIR=/run/myfactory LOG_FORMAT=json RUST_LOG=info

# --- servicios ---------------------------------------------------------------
FROM runtime AS myfactory-tracking
COPY --from=build /out/myfactory-tracking /usr/local/bin/app
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/app"]

# pg_restore, para leer copias `.dump` de pg_dump (memory) y restaurarlas en
# la validación: del repositorio de PostgreSQL (PGDG), en la versión más
# nueva, porque pg_restore solo lee copias de su versión o anteriores (la de
# bookworm es la 15).
FROM runtime AS runtime-pg
ARG PG_CLIENT_VERSION=18
RUN apt-get update \
 && apt-get install -y --no-install-recommends postgresql-common \
 && /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y \
 && apt-get install -y --no-install-recommends postgresql-client-${PG_CLIENT_VERSION} \
 && ln -s /usr/lib/postgresql/${PG_CLIENT_VERSION}/bin/pg_restore /usr/local/bin/pg_restore \
 && ln -s /usr/lib/postgresql/${PG_CLIENT_VERSION}/bin/pg_dump /usr/local/bin/pg_dump \
 && pg_restore --version \
 && rm -rf /var/lib/apt/lists/*

# myfactory-memory necesita git >= 2.38 (merge-tree --write-tree); bookworm trae 2.39.
FROM runtime-pg AS myfactory-memory
RUN apt-get update \
 && apt-get install -y --no-install-recommends git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/myfactory-memory /usr/local/bin/app
USER 10001:10001
ENV WORKSPACES_DIR=/workspaces
ENTRYPOINT ["/usr/local/bin/app"]

# Herramientas de myfactory-analyzer, con versión y checksum fijos:
# - Trivy (vulnerabilidades): checksums oficiales de la release.
# - Typst (informe PDF): la release no publica checksums; estos se calcularon
#   al fijar la versión (v0.15.1).
FROM debian:bookworm-slim AS analyzer-tools
ARG TARGETARCH
ARG TRIVY_VERSION=0.76.2
ARG TRIVY_SHA256_AMD64=bc0fc726e017b8927a62b2d3531d7a84ee01769daf5c99ed866dced54089fdbf
ARG TRIVY_SHA256_ARM64=ab9d51f86e6a5fb936f605faff6b593ac51bc378fff4d3e8b9d58358b9c367c3
ARG TYPST_VERSION=0.15.1
ARG TYPST_SHA256_AMD64=a6d077d0a95eed5a2eba715b2dae06be954f624ccbf85758a03f389ded33118c
ARG TYPST_SHA256_ARM64=5aa8d74a3d906e60ea12a66ac2f37f8eef1b14cbad7182a745e393a10c23dcee
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl xz-utils \
 && rm -rf /var/lib/apt/lists/*
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) t_arch=64bit; t_sum=$TRIVY_SHA256_AMD64; y_arch=x86_64; y_sum=$TYPST_SHA256_AMD64 ;; \
      arm64) t_arch=ARM64; t_sum=$TRIVY_SHA256_ARM64; y_arch=aarch64; y_sum=$TYPST_SHA256_ARM64 ;; \
      *) echo "arquitectura no soportada: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    cd /tmp; \
    curl -fsSL -o trivy.tgz "https://github.com/aquasecurity/trivy/releases/download/v${TRIVY_VERSION}/trivy_${TRIVY_VERSION}_Linux-${t_arch}.tar.gz"; \
    echo "$t_sum  trivy.tgz" | sha256sum -c -; \
    tar -xzf trivy.tgz trivy; \
    curl -fsSL -o typst.txz "https://github.com/typst/typst/releases/download/v${TYPST_VERSION}/typst-${y_arch}-unknown-linux-musl.tar.xz"; \
    echo "$y_sum  typst.txz" | sha256sum -c -; \
    tar -xJf typst.txz --strip-components=1 "typst-${y_arch}-unknown-linux-musl/typst"; \
    install -m 0755 trivy typst /usr/local/bin/

# myfactory-analyzer solo lee: los worktrees que le da myfactory-memory.
# Trivy guarda su base de datos de vulnerabilidades en /var/cache/trivy.
FROM runtime AS myfactory-analyzer
COPY --from=analyzer-tools /usr/local/bin/trivy /usr/local/bin/typst /usr/local/bin/
COPY --from=build /out/myfactory-analyzer /usr/local/bin/app
COPY --from=claude-cli /usr/local/bin/claude /usr/local/bin/claude
RUN mkdir -p /var/cache/trivy && chown 10001:10001 /var/cache/trivy
USER 10001:10001
ENV TRIVY_CACHE_DIR=/var/cache/trivy
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-code: no ejecuta nada del proyecto (eso va al sandbox).
FROM runtime AS myfactory-code
COPY --from=build /out/myfactory-code /usr/local/bin/app
COPY --from=claude-cli /usr/local/bin/claude /usr/local/bin/claude
USER 10001:10001
ENV SANDBOX_ROOT=/workspaces/sandbox
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-ship: escribe los ficheros de despliegue en su worktree y
# despliega por SSH (cliente de OpenSSH). No ejecuta nada del proyecto aquí.
# Con pg_restore: Migrar carga la copia legacy en la BD del servidor por un
# túnel SSH.
FROM runtime-pg AS myfactory-ship
RUN apt-get update \
 && apt-get install -y --no-install-recommends openssh-client \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/myfactory-ship /usr/local/bin/app
COPY --from=claude-cli /usr/local/bin/claude /usr/local/bin/claude
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-ticket: habla con Jira por HTTPS. No toca el workspace.
FROM runtime AS myfactory-ticket
COPY --from=build /out/myfactory-ticket /usr/local/bin/app
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/app"]

# Único contenedor con el socket de Docker. En Compose se le añade el grupo
# del socket, sin capacidades y con el sistema de ficheros de solo lectura.
FROM runtime AS myfactory-sandbox-proxy
COPY --from=build /out/myfactory-sandbox-proxy /usr/local/bin/app
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-validation: prepara la copia del sandbox y lanza los contenedores
# por el proxy; no ejecuta nada del proyecto aquí. La misma imagen es la
# sonda (`probe`) que corre dentro de la red interna de cada validación; con
# pg_restore, para cargar la copia con datos del legacy (`legacy-restore`).
FROM runtime-pg AS myfactory-validation
COPY --from=build /out/myfactory-validation /usr/local/bin/app
USER 10001:10001
ENV SANDBOX_ROOT=/workspaces/sandbox
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-logs: guarda los logs de los módulos de los proyectos. No toca
# el workspace.
FROM runtime AS myfactory-logs
COPY --from=build /out/myfactory-logs /usr/local/bin/app
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/app"]

# myfactory-distill: ejemplos, datasets y versiones del Student. Escribe los
# datasets en MODELS_DIR (carpeta del host, la del entrenador).
FROM runtime AS myfactory-distill
COPY --from=build /out/myfactory-distill /usr/local/bin/app
USER 10001:10001
ENV MODELS_DIR=/models
ENTRYPOINT ["/usr/local/bin/app"]

FROM runtime AS myfactory-api
COPY --from=build /out/myfactory-api /usr/local/bin/app
USER 10001:10001
ENV BIND_ADDR=0.0.0.0:8000
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/app"]
