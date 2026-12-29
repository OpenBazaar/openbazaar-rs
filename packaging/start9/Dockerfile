# syntax=docker/dockerfile:1
# StartOS image for the OpenBazaar home node: the released ob-node image plus
# tini, yq (to read StartOS's config.yaml), and the StartOS entrypoint.
#
# Built by the Makefile beside it, once per architecture. To package a local
# build instead of a release, pass --build-arg OB_NODE_IMAGE=<image> (README.md).

ARG OB_NODE_TAG=0.1.0-alpha.25
ARG OB_NODE_IMAGE=ghcr.io/openbazaar/ob-node:${OB_NODE_TAG}

FROM mikefarah/yq:4 AS yq

FROM ${OB_NODE_IMAGE}
RUN apt-get update && apt-get install -y --no-install-recommends tini && rm -rf /var/lib/apt/lists/*
COPY --from=yq /usr/bin/yq /usr/local/bin/yq
COPY --chmod=755 docker_entrypoint.sh check-api.sh /usr/local/bin/
# Starts as root so the entrypoint can fix ownership of the StartOS volume
# and keep start9/ private; ob-node itself runs as openbazaar (uid 10001).
USER root
ENTRYPOINT ["tini", "--", "docker_entrypoint.sh"]
CMD []
