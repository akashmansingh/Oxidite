# Build context is the repository root (see deploy/docker-compose.yml).

# Stage 1: Build web frontend
FROM oven/bun:1.4 AS web-builder
WORKDIR /app/web
COPY web/package.json web/bun.lock ./
RUN bun install --frozen-lockfile
COPY web/ ./
RUN bun run build

# Stage 2: Build server binary
# Locked dependencies need Rust >= 1.89 (russh, uuid) and the workspace uses edition 2024.
FROM rust:1.90-bookworm AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# Some crates declare integration tests that live outside crates/ (tests/chaos/*.rs).
COPY tests/ tests/
# oxidite-server's build.rs requires web/dist/index.html for release builds, because rust-embed
# compiles the frontend into oxidited.
COPY --from=web-builder /app/web/dist ./web/dist
RUN cargo build --locked --release --bin oxidited

# Stage 3: Runtime image
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    openssl \
    tmux \
    openssh-client \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /var/lib/oxidite --shell /usr/sbin/nologin oxidite

COPY --from=rust-builder /app/target/release/oxidited /usr/local/bin/oxidited
COPY --from=web-builder /app/web/dist /app/web/dist
COPY deploy/entrypoint.sh /usr/local/bin/oxidite-entrypoint
COPY deploy/gen-dev-certs.sh /usr/local/bin/oxidite-gen-dev-certs
# Mount point for the shared development certificates (see deploy/docker-compose.yml).
RUN mkdir /certs && chown oxidite /certs

USER oxidite
WORKDIR /var/lib/oxidite

ENV OXIDITE_WEB_DIR=/app/web/dist
EXPOSE 3030

ENTRYPOINT ["oxidite-entrypoint"]
