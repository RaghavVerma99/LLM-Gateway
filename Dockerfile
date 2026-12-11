# syntax=docker/dockerfile:1
FROM rust:1.86-slim AS builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release --bin llm-gateway --bin gateway-admin --bin fake_provider

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/llm-gateway /usr/local/bin/llm-gateway
COPY --from=builder /app/target/release/gateway-admin /usr/local/bin/gateway-admin
COPY --from=builder /app/target/release/fake_provider /usr/local/bin/fake_provider
COPY migrations ./migrations
ENV LISTEN_ADDR=0.0.0.0:8080
EXPOSE 8080
CMD ["llm-gateway"]
