# syntax=docker/dockerfile:1

# The engine the web UI runs in the browser (WebAssembly), embedded into tucodb with the rest of ui/ by
# its `ui` feature (enabled by default).
FROM rust:1.89-slim-bookworm AS ui
COPY --from=node:20-bookworm-slim /usr/local/bin/node /usr/local/bin/
COPY --from=node:20-bookworm-slim /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && rustup target add wasm32-unknown-unknown
WORKDIR /src
COPY Cargo.lock ./
RUN cargo install --locked wasm-bindgen-cli --version \
    "$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')"
COPY Cargo.toml build.rs ./
COPY src ./src
COPY benches ./benches
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm ./bindings/wasm
COPY ui ./ui
RUN mkdir -p bindings/python/src bindings/node/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs \
    && cd bindings/wasm && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm install && npm run build:release \
    && node /src/ui/scripts/vendor-wasm.mjs

FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY benches ./benches
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm/Cargo.toml ./bindings/wasm/Cargo.toml
COPY --from=ui /src/ui ./ui
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release --locked --bin tucodb

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin tucodb \
    && mkdir -p /data \
    && chown tucodb:tucodb /data

COPY --from=builder /src/target/release/tucodb /usr/local/bin/tucodb

USER tucodb
WORKDIR /data
VOLUME ["/data"]
EXPOSE 7687

ENTRYPOINT ["tucodb"]
CMD ["serve", "--host", "0.0.0.0", "--port", "7687", "--data-dir", "/data", "--ui"]
