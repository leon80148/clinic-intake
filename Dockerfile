# Multi-stage build for clinic-intake (Vue 3 frontend + Rust Axum server)
FROM node:22-slim AS web-builder

WORKDIR /web

RUN corepack enable && corepack prepare pnpm@10.26.2 --activate

COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile

COPY web ./
RUN pnpm build && pnpm build:staff

FROM rust:slim-bookworm AS builder

WORKDIR /build

RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml ./
COPY Cargo.lock ./
COPY src ./src
COPY sql ./sql
COPY tests ./tests
COPY prompts ./prompts

RUN cargo build --release --locked --bin clinic-intake

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/* \
  && useradd -r -u 10001 -s /sbin/nologin intake

WORKDIR /app

COPY --from=builder /build/target/release/clinic-intake /app/clinic-intake
COPY --from=web-builder /web/dist /app/web/dist
COPY --from=web-builder /web/dist-staff /app/web/dist-staff

RUN chown -R intake:intake /app

USER intake

ENV HOST=0.0.0.0 \
    PORT=5410 \
    WEB_DIST_DIR=/app/web/dist \
    STAFF_WEB_DIST_DIR=/app/web/dist-staff

EXPOSE 5410 5411

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:5410/health || exit 1

ENTRYPOINT ["/app/clinic-intake"]
