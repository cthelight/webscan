# syntax=docker/dockerfile:1

# ---------------------------------------------------------------------------
# Build stage: compile a static musl binary.
#
# rust:alpine's host target is x86_64-unknown-linux-musl, so a plain
# `cargo build --release` already produces a fully static binary that needs
# no libc at runtime.
# ---------------------------------------------------------------------------
FROM rust:1-alpine AS builder

WORKDIR /build

# Compile dependencies first (cached layer): a stub crate builds all deps,
# then the real sources replace the stub and only our crate is recompiled.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo "fn main() {}" > src/main.rs \
    && mkdir -p src/static \
    && echo "" > src/static/index.html \
    && cargo build --release --locked \
    && rm -rf src

# Real sources (src/static is embedded into the binary via rust-embed).
COPY src ./src
RUN touch src/main.rs \
    && cargo build --release --locked \
    && strip target/release/webscan

# ---------------------------------------------------------------------------
# Runtime stage: minimal Alpine + SANE with the Fujitsu backend.
#
# The `sane-backend-fujitsu` package drops a `/etc/sane.d/dll.d/fujitsu`
# entry, so the backend is enabled automatically — no dll.conf editing needed.
# ---------------------------------------------------------------------------
FROM alpine:3.22

# sane-utils        -> scanimage
# sane              -> libsane (core SANE runtime)
# sane-backend-fujitsu -> Fujitsu ScanSnap backend (iX500: USB 04c5:132b)
# libusb            -> USB transport used by the fujitsu backend
# tzdata            -> local-time filenames/timestamps (set TZ to taste)
RUN apk add --no-cache \
        sane-utils \
        sane \
        sane-backend-fujitsu \
        libusb \
        tzdata

# Unprivileged user so the container can be run with `docker run --user`.
# The default stays root on purpose: root (via Docker's DAC_OVERRIDE cap)
# can access the USB device nodes with no host-side setup at all. Non-root
# works too, but needs a udev rule on the host to make the scanner node
# writable — see README, "Running as non-root".
RUN adduser -D -u 1000 -h /home/webscan -s /sbin/nologin webscan

COPY --from=builder /build/target/release/webscan /usr/local/bin/webscan

# Scanned PDFs land here; mount a volume over it. Owned by `webscan` (uid
# 1000) so anonymous volumes also work under `--user 1000:1000`.
RUN mkdir -p /scans && chown -R webscan:webscan /scans

VOLUME /scans

EXPOSE 8080

# Busybox wget is enough for the health check.
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s \
    CMD wget -qO- http://127.0.0.1:8080/api/health >/dev/null 2>&1 || exit 1

ENTRYPOINT ["webscan"]
