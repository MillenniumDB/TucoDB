# syntax=docker/dockerfile:1

# Admin UI assets (ui/dist), embedded into tucodb-server by its `ui` feature.
FROM node:20-bookworm-slim AS ui
WORKDIR /src/ui
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
COPY ui/package.json ./
RUN npm install
COPY ui/build.mjs ui/index.html ui/style.css ui/tsconfig.json ./
COPY ui/src ./src
# The UI bundles the TypeScript client from source.
COPY bindings/client-ts/src /src/bindings/client-ts/src
RUN npm run build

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
COPY --from=ui /src/ui/dist ./ui/dist
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release --locked --bin tucodb \
    && cargo build --release --locked -p tucodb-server --features ui,mcp --bin tucodb-server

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
CMD ["--host", "0.0.0.0", "--port", "7687", "--data-dir", "/data", "--ui"]
