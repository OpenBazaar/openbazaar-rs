# syntax=docker/dockerfile:1
# Mainnet seed / discovery replica + clearnet ob-gateway for Railway.
#
# One container runs:
#   - C tor (SOCKS + control, same pattern as packaging/railway/vendor.sh)
#   - ob-node --network mainnet --remote --discovery-replica on 127.0.0.1:8787
#   - ob-gateway on 0.0.0.0:$PORT (Railway HTTPS → clearnet marketplace)
#
# Railway:
#   RAILWAY_DOCKERFILE_PATH=packaging/railway/mainnet-gateway.Dockerfile
#   Attach a persistent volume at /data (do NOT declare VOLUME here — Railway
#   rejects the keyword).
#   Required env: OB_VAULT_PASSPHRASE
#   Recommended: OB_GATEWAY_ORIGIN=https://shop.openbazaar.org (or leave unset
#   to derive https://$RAILWAY_PUBLIC_DOMAIN)
#   Optional: OB_BOOTSTRAP_REPLICA=onion[,onion...], PORT=8080,
#   OB_GATEWAY_REFRESH_SECS, OB_NODE_PORT
#
# Build context is the repository root.

FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates crates
COPY vendor vendor
COPY scripts scripts
ARG OB_BUILD_COMMIT=unknown
ARG OB_BUILD_DIRTY=false
ARG OB_BUILD_KIND=dev
ENV OB_BUILD_COMMIT=$OB_BUILD_COMMIT OB_BUILD_DIRTY=$OB_BUILD_DIRTY OB_BUILD_KIND=$OB_BUILD_KIND
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=cargo-target-mainnet-gateway,target=/src/target,sharing=locked \
    cargo build --release --locked -p ob-node -p ob-gateway \
    && cp target/release/ob-node /ob-node \
    && cp target/release/ob-gateway /ob-gateway

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      libssl3 \
      tor \
      util-linux \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --user-group --home-dir /data --shell /usr/sbin/nologin openbazaar \
    && install -d -m 700 -o openbazaar -g openbazaar /data
# Do not declare VOLUME: Railway rejects the keyword and mounts /data itself.
COPY --from=build /ob-node /usr/local/bin/ob-node
COPY --from=build /ob-gateway /usr/local/bin/ob-gateway
COPY --chmod=755 packaging/railway/mainnet-gateway.sh /usr/local/bin/mainnet-gateway
ENV OB_NODE_PORT=8787 \
    PORT=8080 \
    OB_GATEWAY_NETWORK=mainnet \
    OB_GATEWAY_REFRESH_SECS=60 \
    OB_NODE_URL=http://127.0.0.1:8787
EXPOSE 8080
ENTRYPOINT ["mainnet-gateway"]
