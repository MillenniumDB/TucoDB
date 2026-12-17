# syntax=docker/dockerfile:1

FROM rust:1.89-slim AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY server ./server
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm/Cargo.toml ./bindings/wasm/Cargo.toml
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release -p hupaludb -p hupaludb-server --bins

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin hupaludb \
    && mkdir -p /data \
    && chown hupaludb:hupaludb /data

COPY --from=builder /src/target/release/hupaludb /usr/local/bin/hupaludb
COPY --from=builder /src/target/release/hupaludb-server /usr/local/bin/hupaludb-server

USER hupaludb
WORKDIR /data
VOLUME ["/data"]
EXPOSE 7687

ENTRYPOINT ["hupaludb-server"]
CMD ["--host", "0.0.0.0", "--port", "7687", "--data-dir", "/data"]
