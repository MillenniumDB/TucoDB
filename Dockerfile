# syntax=docker/dockerfile:1

FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
COPY server ./server
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm/Cargo.toml ./bindings/wasm/Cargo.toml
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release --locked --bin tucodb \
    && cargo build --release --locked -p tucodb-server --features mcp --bin tucodb-server

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin tucodb \
    && mkdir -p /data \
    && chown tucodb:tucodb /data

COPY --from=builder /src/target/release/tucodb /usr/local/bin/tucodb
COPY --from=builder /src/target/release/tucodb-server /usr/local/bin/tucodb-server

USER tucodb
WORKDIR /data
VOLUME ["/data"]
EXPOSE 7687

ENTRYPOINT ["tucodb-server"]
CMD ["--host", "0.0.0.0", "--port", "7687", "--data-dir", "/data"]
