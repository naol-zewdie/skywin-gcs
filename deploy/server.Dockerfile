# Skywin operations server with the operations-centre pages built in.
# Build context: the repository root (deploy/compose.yaml sets it).

ARG RUST_VERSION=1.100

# --- 1. Operations-centre pages -----------------------------------------------------------
FROM node:22-bookworm-slim AS web
WORKDIR /clients
COPY clients/package.json clients/package-lock.json clients/tsconfig.base.json ./
COPY clients/shared/package.json shared/
COPY clients/pilot/package.json pilot/
COPY clients/ops/package.json ops/
RUN npm ci --no-audit --no-fund
COPY clients/ ./
RUN npm run build -w ops

# --- 2. Server binary ---------------------------------------------------------------------
FROM rust:${RUST_VERSION}-bookworm AS server
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p skywin-server \
    && cp target/release/skywin-server /usr/local/bin/skywin-server

# --- 3. Runtime ---------------------------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home skywin \
    && mkdir -p /var/lib/skywin && chown skywin /var/lib/skywin
COPY --from=server /usr/local/bin/skywin-server /usr/local/bin/skywin-server
COPY --from=web /clients/ops/dist /usr/share/skywin/ops
COPY config/maintenance.yaml /etc/skywin/maintenance.yaml
COPY deploy/server.yaml /etc/skywin/server.yaml
USER skywin
# Certificate, users, flight logs: everything the server writes lives in this volume.
VOLUME ["/var/lib/skywin"]
EXPOSE 8720
ENTRYPOINT ["skywin-server", "--config", "/etc/skywin/server.yaml"]
CMD ["serve"]
