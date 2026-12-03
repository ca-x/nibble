# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM node:24-bookworm-slim AS web
WORKDIR /source/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY web/ ./
RUN npm run build

FROM rust:1.97.1-bookworm AS build
ARG TARGETARCH
WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY rust/app/ ./rust/app/
COPY --from=web /source/web/dist/ ./web/dist/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,id=nibble-rust-${TARGETARCH},target=/source/target,sharing=locked \
    cargo build --locked --release -p nibble && install -Dm755 target/release/nibble /out/nibble

FROM debian:bookworm-slim AS runtime
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl git gosu passwd && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 1000 nibble && \
    useradd --uid 1000 --gid nibble --home-dir /opengist --no-create-home nibble && \
    install -d -o nibble -g nibble /opengist

COPY --from=build /out/nibble /usr/local/bin/nibble
COPY docker/entrypoint.sh docker/healthcheck.sh /usr/local/bin/
COPY docker/config.yml /config.yml

ENV HOME=/opengist OG_OPENGIST_HOME=/opengist
WORKDIR /opengist
VOLUME ["/opengist"]
EXPOSE 6157 2222
HEALTHCHECK --interval=60s --timeout=5s --start-period=15s --retries=3 CMD ["/usr/local/bin/healthcheck.sh"]
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["--config", "/config.yml"]
