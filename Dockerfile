# Storykeep: the server with the client embedded, as one image. See docs/deploy.md.
FROM rust:1-slim-trixie AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates pkg-config \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown
# Trunk fetches the wasm-bindgen that matches Cargo.lock, and this wasm-opt, by itself.
ENV TRUNK_VERSION=0.21.14 TRUNK_TOOLS_WASM_OPT=version_133
RUN curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-$(uname -m)-unknown-linux-gnu.tar.gz" \
    | tar -xz -C /usr/local/bin trunk
WORKDIR /src
COPY . .
ENV SQLX_OFFLINE=true
RUN cd crates/client && trunk build --release --locked
RUN cargo build --release --locked -p storykeep-server --features bundle

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --no-create-home storykeep
COPY --from=build /src/target/release/storykeep-server /usr/local/bin/
USER storykeep
ENV BIND_ADDR=0.0.0.0:3030
EXPOSE 3030
# What the server shuts down cleanly on.
STOPSIGNAL SIGINT
CMD ["storykeep-server"]
