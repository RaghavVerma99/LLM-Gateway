# syntax=docker/dockerfile:1
FROM rust:1.86-slim AS builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release --locked --bin llm-gateway --bin gateway-admin --bin fake_provider

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home /app --shell /usr/sbin/nologin gateway
WORKDIR /app
COPY --from=builder /app/target/release/llm-gateway /usr/local/bin/llm-gateway
COPY --from=builder /app/target/release/gateway-admin /usr/local/bin/gateway-admin
COPY --from=builder /app/target/release/fake_provider /usr/local/bin/fake_provider
COPY migrations ./migrations
ENV LISTEN_ADDR=0.0.0.0:8080
EXPOSE 8080
USER gateway
HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1
CMD ["llm-gateway"]
