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
        -p myfactory-tracking -p myfactory-memory -p myfactory-api \
 && mkdir -p /out \
 && cp target/release/myfactory-tracking target/release/myfactory-memory \
       target/release/myfactory-api /out/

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

# myfactory-memory necesita git >= 2.38 (merge-tree --write-tree); bookworm trae 2.39.
FROM runtime AS myfactory-memory
RUN apt-get update \
 && apt-get install -y --no-install-recommends git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/myfactory-memory /usr/local/bin/app
USER 10001:10001
ENV WORKSPACES_DIR=/workspaces
ENTRYPOINT ["/usr/local/bin/app"]

FROM runtime AS myfactory-api
COPY --from=build /out/myfactory-api /usr/local/bin/app
USER 10001:10001
ENV BIND_ADDR=0.0.0.0:8000
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/app"]
