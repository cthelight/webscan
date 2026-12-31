# webscan — Rust builds, the Docker image, and release publishing.
#
#   make                 show this help
#   make version         print the image version/tag set for this checkout
#   make doctor          check prerequisites; print instructions, change nothing
#   make build           build PLATFORMS into an OCI tarball under dist/
#   make push            build PLATFORMS and push them to the registry
#   make push-docs       publish DOCKERHUB.md as the Docker Hub repo description
#                        (reuses the `docker login` credential; needs curl + jq)
#   make dev             build for this machine's arch only, load into docker
#   make demo            run the dev image with the mock scanner and press its
#                        virtual button
#   make check           verify locally: fmt, clippy, tests, release build
#   make login           docker login (needed once before `make push`)
#   make clean           remove dist/
#
# Rust development:
#   make debug           build the debug binaries (default cargo build)
#   make release         build the release binaries
#   make install         install webscan into $(BINDIR)
#   make uninstall       remove the installed binary
#   make test            run the test suite
#   make clippy          run clippy lints (denying warnings)
#   make fmt             format the crate
#   make lint            check formatting and lints without modifying files
#
# Overridable variables (command line wins):
#   IMAGE      image name/repo            (default cthelight/webscan)
#   VERSION    image version tag          (default: derived from git, below)
#   PLATFORMS  comma-separated platforms  (default: this machine's own arch;
#            multi-arch is not wired up yet, but the variable and the buildx
#            builder accept more platforms as soon as the image supports them)
#   BUILDER    buildx builder name        (default webscan)
#   DIST       artifact directory         (default dist)
#   DEMO_PORT  host port for `make demo`  (default 8081, so a running webscan
#            on :8080 does not collide)
#   PREFIX     install prefix             (default ~/.local)
#   BINDIR     binary directory           (default $(PREFIX)/bin)
#   CARGO      cargo executable           (default cargo)
#   DOCKER     docker executable          (default docker)
#
# Version derivation:
#   * HEAD is exactly on a tag vA.B.C  ->  vA.B.C (plus a :latest tag)
#   * otherwise                        ->  most recent vX.Y.Z + "-" + current
#                                          sha (v0.0.0-<sha> if no tags exist)
#
# This Makefile does NOT change the host system. It creates Docker objects
# (a buildx builder, pulled images) and writes artifacts under dist/ — the
# usual things a build does. `push` / `push-docs` change remote state (the
# registry, the Hub repo description) and nothing else.

IMAGE     ?= cthelight/webscan
PLATFORMS ?= $(NATIVE)
BUILDER   ?= webscan
DIST      ?= dist
DEMO_PORT ?= 8081

PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
CARGO  ?= cargo
DOCKER ?= docker

BIN      = webscan
RELEASE_DIR = target/release

# What this machine runs natively. (No `case` here: a `)` in the pattern
# would end make's $(shell ...) early.)
NATIVE := $(shell m=$$(uname -m); \
	if [ "$$m" = x86_64 ]; then echo linux/amd64; \
	elif [ "$$m" = aarch64 ]; then echo linux/arm64; \
	else echo unknown; fi)

# ------------------------------------------------------------- versioning --
GIT_SHA := $(shell git rev-parse --short HEAD 2>/dev/null || echo unknown)
# Exact tag of the form vA.B.C, if HEAD sits on one.
EXACT_TAG := $(shell t=$$(git describe --tags --exact-match 2>/dev/null); \
	echo "$$t" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$$')
# Most recent vX.Y.Z tag reachable from HEAD.
LATEST_TAG := $(shell git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || echo v0.0.0)

ifeq ($(strip $(EXACT_TAG)),)
VERSION ?= $(LATEST_TAG)-$(GIT_SHA)
else
VERSION ?= $(EXACT_TAG)
endif

TAGS := $(IMAGE):$(VERSION)
# :latest only moves on an exact version tag, never on a sha build.
ifneq ($(strip $(EXACT_TAG)),)
TAGS += $(IMAGE):latest
endif

.DEFAULT_GOAL := help

.PHONY: help version builder doctor build push push-docs dev demo check login clean \
	debug release install uninstall test clippy fmt lint

.PHONY: help
help:
	@echo "webscan — current image settings:"
	@echo "  IMAGE     = $(IMAGE)"
	@echo "  VERSION   = $(VERSION)"
	@echo "  TAGS      = $(TAGS)"
	@echo "  PLATFORMS = $(PLATFORMS)"
	@echo "  BUILDER   = $(BUILDER)   (dist = $(DIST))"
	@echo ""
	@echo "image targets:"
	@echo "  make version   print the computed version and tags"
	@echo "  make doctor    check prerequisites; print instructions, change nothing"
	@echo "  make build     build platforms -> $(DIST)/ OCI tarball"
	@echo "  make push      build and push (needs: make login)"
	@echo "  make push-docs publish DOCKERHUB.md as the Hub repo description"
	@echo "  make dev       build+load for this machine only (fast iteration)"
	@echo "  make demo      run the dev image with the mock scanner"
	@echo "  make check     verify locally: fmt, clippy, tests, release build"
	@echo "  make login     docker login (once, before push)"
	@echo "  make clean     remove $(DIST)/"
	@echo ""
	@echo "rust targets:"
	@echo "  make debug / release / install / uninstall"
	@echo "  make test / clippy / fmt / lint"
	@echo ""
	@echo "override any setting on the command line, e.g.:"
	@echo "  make IMAGE=ghcr.io/me/webscan VERSION=1.2.3 push"

.PHONY: version
version:
	@echo "$(VERSION)"

# The docker driver can only build the host's own architecture, so anything
# beyond that (and --push) needs a docker-container builder. This is an object
# inside Docker (like a pulled image), not a host change; created on demand.
.PHONY: builder
builder:
	@if ! $(DOCKER) buildx inspect $(BUILDER) >/dev/null 2>&1 ; then \
		echo "creating buildx builder '$(BUILDER)' (docker-container driver)..." ; \
		$(DOCKER) buildx create --name $(BUILDER) --driver docker-container --bootstrap ; \
	fi

.PHONY: doctor
doctor:
	@echo "image:     $(IMAGE)"
	@echo "version:   $(VERSION)"
	@echo "tags:      $(TAGS)"
	@echo "platforms: $(PLATFORMS)"
	@echo ""
	@command -v $(DOCKER) >/dev/null 2>&1 && echo "ok      docker" || echo "MISSING docker"
	@$(DOCKER) buildx version >/dev/null 2>&1 && echo "ok      docker buildx" || echo "MISSING docker buildx"
	@if $(DOCKER) buildx inspect $(BUILDER) >/dev/null 2>&1 ; then \
		echo "ok      buildx builder '$(BUILDER)' exists" ; \
	else \
		echo "note    buildx builder '$(BUILDER)' not created yet (build/push create it on demand)" ; \
	fi
	@command -v $(CARGO) >/dev/null 2>&1 && echo "ok      $(CARGO)" || echo "MISSING $(CARGO)"
	@command -v curl >/dev/null 2>&1 && echo "ok      curl (push-docs)" || echo "MISSING curl (needed by push-docs)"
	@command -v jq >/dev/null 2>&1 && echo "ok      jq (push-docs)" || echo "MISSING jq (needed by push-docs)"
	@for p in $$(echo $(PLATFORMS) | tr ',' ' ') ; do \
		if [ "$$p" = "$(NATIVE)" ] ; then \
			echo "ok      $$p (native)" ; \
		else \
			echo "note    $$p — multi-arch is not wired up yet; the image currently builds $(NATIVE) only" ; \
		fi ; \
	done

.PHONY: build
build: builder
	@mkdir -p $(DIST)
	$(DOCKER) buildx build --builder $(BUILDER) \
		--platform $(PLATFORMS) \
		$(addprefix --tag ,$(TAGS)) \
		--output type=oci,dest=$(DIST)/$(notdir $(IMAGE))-$(VERSION).tar \
		.
	@echo "wrote $(DIST)/$(notdir $(IMAGE))-$(VERSION).tar"

.PHONY: push
push: builder
	$(DOCKER) buildx build --builder $(BUILDER) \
		--platform $(PLATFORMS) \
		$(addprefix --tag ,$(TAGS)) \
		--push \
		.

# Publish DOCKERHUB.md as the Docker Hub repo description. The Hub readme is
# repo metadata, not image content, so `make push` never updates it. Reuses
# the credential from `docker login` (~/.docker/config.json, or its
# credsStore helper) — no extra configuration. Needs curl and jq. The
# credential goes to curl on stdin, never as an argument: argv is
# world-visible via ps/proc, the environment is not (same-user caveat aside,
# nothing else on the box can read it).
# (No '#' comment lines inside the recipe: a line not ending in '\' splits
# the recipe into separate shells and loses every variable.)
.PHONY: push-docs
push-docs:
	@set -e; \
	repo='$(IMAGE)'; \
	case "$$repo" in \
	*/*/*) echo "IMAGE=$$repo is not a Docker Hub repo (want namespace/name)" >&2; exit 1 ;; \
	esac; \
	ns=$${repo%%/*}; \
	case "$$ns" in \
	*.*|localhost) echo "IMAGE=$$repo names a registry host — push-docs is for Docker Hub only" >&2; exit 1 ;; \
	esac; \
	command -v curl >/dev/null 2>&1 || { echo "push-docs needs curl" >&2; exit 1; }; \
	command -v jq >/dev/null 2>&1 || { echo "push-docs needs jq" >&2; exit 1; }; \
	cfg="$${DOCKER_CONFIG:-$$HOME/.docker}/config.json"; \
	user=; pass=; \
	if [ -f "$$cfg" ]; then \
		auth=$$(jq -r '.auths["https://index.docker.io/v1/"].auth // empty' "$$cfg"); \
		if [ -n "$$auth" ]; then \
			cred=$$(printf '%s' "$$auth" | base64 -d); \
			user=$${cred%%:*}; pass=$${cred#*:}; \
		else \
			store=$$(jq -r '.credsStore // empty' "$$cfg"); \
			if [ -n "$$store" ]; then \
				cred=$$(echo "https://index.docker.io/v1/" | "docker-credential-$$store" get); \
				user=$$(printf '%s' "$$cred" | jq -r '.Username // empty'); \
				pass=$$(printf '%s' "$$cred" | jq -r '.Secret // empty'); \
			fi; \
		fi; \
	fi; \
	if [ -z "$$user" ] || [ -z "$$pass" ]; then \
		echo "no Docker Hub login found — run 'make login' (docker login) first" >&2; \
		exit 1; \
	fi; \
	echo "authenticating to Docker Hub as '$$user' (from docker login)..."; \
	token=$$(jq -n --arg u "$$user" --arg p "$$pass" \
		'{username: $$u, password: $$p}' \
		| curl -sf -X POST https://hub.docker.com/v2/users/login \
			-H 'Content-Type: application/json' \
			--data @- \
		| jq -r '.token // empty'); \
	if [ -z "$$token" ]; then \
		echo "Docker Hub rejected the stored credential — re-run 'make login'" >&2; \
		exit 1; \
	fi; \
	resp=$$(mktemp); \
	code=$$(jq -n --rawfile md DOCKERHUB.md '{full_description: $$md}' \
		| curl -s -o "$$resp" -w '%{http_code}' -X PATCH \
			"https://hub.docker.com/v2/repositories/$$repo/" \
			-H "Authorization: JWT $$token" \
			-H 'Content-Type: application/json' \
			--data @-); \
	rm -f "$$resp"; \
	if [ "$$code" = 200 ]; then \
		echo "updated $$repo description from DOCKERHUB.md"; \
	else \
		echo "Hub API returned HTTP $$code — repo missing or token lacks permission?" >&2; \
		exit 1; \
	fi

.PHONY: dev
dev:
	$(DOCKER) buildx build --platform $(NATIVE) --load \
		--tag $(IMAGE):dev .

# Hardware-free showcase: the image ships a mock scanner (WEBSCAN_MOCK=1) that
# fakes an iX500 — including its button sensor and the resolution limits it
# reports. Run it, press the virtual button through the API, and the "scan"
# lands as a real PDF in dist/demo-scans on the host. The container is left
# running so the UI can be poked; stop it with `docker rm -f webscan-demo`.
.PHONY: demo
demo: dev
	@set -e; \
	$(DOCKER) rm -f webscan-demo >/dev/null 2>&1 || true; \
	mkdir -p $(DIST)/demo-scans; \
	chmod 1777 $(DIST)/demo-scans; \
	$(DOCKER) run -d --name webscan-demo \
		-p $(DEMO_PORT):8080 \
		-e WEBSCAN_MOCK=1 \
		-v $(CURDIR)/$(DIST)/demo-scans:/scans \
		$(IMAGE):dev >/dev/null; \
	echo "waiting for webscan to come up..."; \
	i=0; \
	while [ $$i -lt 60 ]; do \
		curl -sf "http://localhost:$(DEMO_PORT)/api/health" >/dev/null 2>&1 && break; \
		sleep 0.5; i=$$((i+1)); \
	done; \
	curl -sf -X POST "http://localhost:$(DEMO_PORT)/api/simulate-button" >/dev/null; \
	echo "pressed the virtual button — waiting for the mock scan..."; \
	i=0; \
	while [ $$i -lt 120 ] && ! ls $(DIST)/demo-scans/*.pdf >/dev/null 2>&1; do \
		sleep 0.5; i=$$((i+1)); \
	done; \
	echo; \
	echo "demo container 'webscan-demo' on http://localhost:$(DEMO_PORT)/ (mock scanner)"; \
	echo "stop it with: $(DOCKER) rm -f webscan-demo"; \
	echo "scanned file(s) in $(DIST)/demo-scans/:"; \
	ls -l $(DIST)/demo-scans/ | sed 's/^/  /'

# Local verification — everything a change should pass before it ships.
# The release check is the point: debug builds can compile out
# release-only paths, so only a release-mode check proves they still
# build.
.PHONY: check
check:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets -- -D warnings
	$(CARGO) test
	$(CARGO) check --release

.PHONY: login
login:
	$(DOCKER) login

.PHONY: clean
clean:
	rm -rf $(DIST)

## ---- Rust development targets -------------------------------------------

## Build the debug binaries
.PHONY: debug
debug:
	$(CARGO) build

## Build the release binaries
.PHONY: release
release:
	$(CARGO) build --release

## Install the release binary into $(BINDIR)
.PHONY: install
install: release
	install -d $(BINDIR)
	install -m 0755 $(RELEASE_DIR)/$(BIN) $(BINDIR)/$(BIN)

## Remove the installed binary
.PHONY: uninstall
uninstall:
	rm -f $(BINDIR)/$(BIN)

## Run the test suite
.PHONY: test
test:
	$(CARGO) test

## Run clippy lints (denying warnings)
.PHONY: clippy
clippy:
	$(CARGO) clippy --all-targets -- -D warnings

## Format the crate
.PHONY: fmt
fmt:
	$(CARGO) fmt --all

## Check formatting and lints without modifying files
.PHONY: lint
lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets -- -D warnings
