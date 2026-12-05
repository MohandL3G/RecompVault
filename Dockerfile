# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p recompvault-api

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --uid 10001 recompvault

COPY --from=builder /app/target/release/recompvault-api /usr/local/bin/recompvault-api

USER recompvault

ENV HOST=0.0.0.0 \
    PORT=5060 \
    RUST_LOG=recompvault_api=info,tower_http=info

EXPOSE 5060

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:5060/api/health || exit 1

ENTRYPOINT ["/usr/local/bin/recompvault-api"]
