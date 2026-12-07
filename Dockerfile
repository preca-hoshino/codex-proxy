# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS rust-builder
ARG TARGETARCH
ARG GIT_COMMIT=unknown
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools binutils ca-certificates \
    && rm -rf /var/lib/apt/lists/*

RUN ARCH="${TARGETARCH:-$(dpkg --print-architecture)}" \
    && case "${ARCH}" in \
      amd64) echo "x86_64-unknown-linux-musl" > /tmp/rust-target ;; \
      arm64) echo "aarch64-unknown-linux-musl" > /tmp/rust-target ;; \
      *) echo "Unsupported TARGETARCH: ${ARCH}" >&2; exit 1 ;; \
    esac \
    && rustup target add "$(cat /tmp/rust-target)"

COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY web ./web

RUN TARGET="$(cat /tmp/rust-target)" \
    && export CODEX_PROXY_GIT_COMMIT="${GIT_COMMIT}" \
    && export CC_x86_64_unknown_linux_musl=musl-gcc \
    && export CC_aarch64_unknown_linux_musl=musl-gcc \
    && export RUSTFLAGS="-C target-feature=+crt-static" \
    && cargo build --release --locked --bin codex-proxy --target "${TARGET}" \
    && install -Dm755 "target/${TARGET}/release/codex-proxy" /out/codex-proxy \
    && (! readelf -l /out/codex-proxy | grep -q 'INTERP') \
    && install -d -m 0755 -o 65532 -g 65532 /out/data

FROM scratch
ARG GIT_COMMIT=unknown
LABEL org.opencontainers.image.title="Codex Proxy" \
      org.opencontainers.image.description="Personal multi-account OpenAI & Codex proxy with Web management console" \
      org.opencontainers.image.source="https://github.com/preca-hoshino/codex-proxy" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.revision="${GIT_COMMIT}"

COPY --from=rust-builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=rust-builder /out/codex-proxy /codex-proxy
COPY --from=rust-builder --chown=65532:65532 /out/data /data

WORKDIR /data
USER 65532:65532
EXPOSE 8318

ENTRYPOINT ["/codex-proxy"]
CMD ["--config", "/data/config.toml", "serve"]
