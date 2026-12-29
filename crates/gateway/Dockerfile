# syntax=docker/dockerfile:1
# Clearnet storefront gateway for shop.openbazaar.org
#
#   docker build -t ob-gateway -f crates/gateway/Dockerfile .
#   docker run --rm -p 8080:8080 \
#     -e OB_NODE_URL=http://host.docker.internal:8787 \
#     -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
#     ob-gateway

FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates crates
COPY vendor vendor
COPY scripts scripts
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=cargo-target-ob-gateway,target=/src/target,sharing=locked \
    cargo build --release --locked -p ob-gateway && cp target/release/ob-gateway /ob-gateway

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10002 --user-group --home-dir /tmp --shell /usr/sbin/nologin gateway
COPY --from=build /ob-gateway /usr/local/bin/ob-gateway
USER gateway
ENV OB_GATEWAY_LISTEN=0.0.0.0:8080 \
    OB_NODE_URL=http://127.0.0.1:8787 \
    OB_GATEWAY_ORIGIN=https://shop.openbazaar.org
EXPOSE 8080
ENTRYPOINT ["ob-gateway"]
