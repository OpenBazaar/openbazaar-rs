# Build the OpenBazaar StartOS package (openbazaar.s9pk). See README.md.
#
#   make            universal package (x86_64 and aarch64), then verify
#   make x86        x86_64 only
#   make arm        aarch64 only
#   make validate   check manifest, scripts, and procedures without building
#   make install    sideload to the server in ~/.embassy/config.yaml
#   make clean
#
# OB_NODE_IMAGE=<image> packages that ob-node image instead of the release
# named by OB_NODE_TAG in the Dockerfile.

PKG_ID := $(shell sed -n 's/^id: *//p' manifest.yaml)
PKG_VERSION := $(shell sed -n 's/^version: *//p' manifest.yaml)
TS_FILES := $(shell find scripts -name '*.ts')
BUILD_ARGS := $(if $(OB_NODE_IMAGE),--build-arg OB_NODE_IMAGE=$(OB_NODE_IMAGE))
IMAGE_INPUTS := Dockerfile docker_entrypoint.sh check-api.sh manifest.yaml

.DELETE_ON_ERROR:
.PHONY: all verify arm x86 install validate clean

all: verify

verify: $(PKG_ID).s9pk
	@start-sdk verify s9pk $(PKG_ID).s9pk
	@echo " Done!"
	@echo "   Filesize: $(shell du -h $(PKG_ID).s9pk) is ready"

arm:
	@rm -f docker-images/x86_64.tar
	@ARCH=aarch64 $(MAKE)

x86:
	@rm -f docker-images/aarch64.tar
	@ARCH=x86_64 $(MAKE)

install:
ifeq (,$(wildcard ~/.embassy/config.yaml))
	@echo; echo "You must define \"host: http://server-name.local\" in ~/.embassy/config.yaml first"; echo
else
	@[ -f $(PKG_ID).s9pk ] || $(MAKE)
	start-cli package install $(PKG_ID).s9pk
endif

validate:
	python3 validate.py

clean:
	rm -rf docker-images
	rm -f $(PKG_ID).s9pk
	rm -f scripts/*.js

scripts/embassy.js: $(TS_FILES)
	deno run --allow-read --allow-write --allow-env --allow-net scripts/bundle.ts

docker-images/aarch64.tar: $(IMAGE_INPUTS)
ifeq ($(ARCH),x86_64)
else
	mkdir -p docker-images
	docker buildx build $(BUILD_ARGS) --tag start9/$(PKG_ID)/main:$(PKG_VERSION) --platform=linux/arm64 -o type=docker,dest=docker-images/aarch64.tar .
endif

docker-images/x86_64.tar: $(IMAGE_INPUTS)
ifeq ($(ARCH),aarch64)
else
	mkdir -p docker-images
	docker buildx build $(BUILD_ARGS) --tag start9/$(PKG_ID)/main:$(PKG_VERSION) --platform=linux/amd64 -o type=docker,dest=docker-images/x86_64.tar .
endif

$(PKG_ID).s9pk: manifest.yaml instructions.md icon.png LICENSE scripts/embassy.js docker-images/aarch64.tar docker-images/x86_64.tar
ifeq ($(ARCH),aarch64)
	@echo "start-sdk: Preparing aarch64 package ..."
else ifeq ($(ARCH),x86_64)
	@echo "start-sdk: Preparing x86_64 package ..."
else
	@echo "start-sdk: Preparing Universal Package ..."
endif
	@start-sdk pack
