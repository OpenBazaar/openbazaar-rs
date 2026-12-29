# syntax=docker/dockerfile:1
# A Testnet4 introduction for Railway (intro-a, intro-b).
# The service keeps its existing /data volume. The compiled introduction
# address is the ob-orders key already on that volume. This image pins
# --network testnet4 and republishes that key through C tor.
#
# Railway: set RAILWAY_DOCKERFILE_PATH=packaging/railway/intro.Dockerfile
# and keep the volume mounted at /data. Do not create a new volume.

FROM rust:1-bookworm AS node-build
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
RUN cargo build --release --locked -p ob-node && cp target/release/ob-node /ob-node

FROM node:22-bookworm-slim AS web-build
WORKDIR /src/apps/mobile
COPY apps/mobile/package.json apps/mobile/package-lock.json ./
RUN npm ci
COPY apps/mobile ./
RUN npm run build

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 tor util-linux && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --user-group --home-dir /data --shell /usr/sbin/nologin openbazaar
COPY --from=node-build /ob-node /usr/local/bin/ob-node
COPY --from=web-build /src/apps/mobile/dist /usr/share/openbazaar/web
COPY --chmod=755 packaging/railway/intro.sh /usr/local/bin/intro
CMD ["intro"]
