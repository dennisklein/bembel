# syntax=docker/dockerfile:1
# The image ghcr.io/dennisklein/bembel: one binary, no shell, not root.
#
# Behind a TLS proxy, give its CA bundle as a build secret; it is used only
# for the downloads and is not in the image:
#   docker build --secret id=ca-bundle,src=/path/to/ca.crt .

# The UI files do not depend on the platform, so they build once on the
# platform of the builder. The build fails without the UI.
FROM --platform=$BUILDPLATFORM node:22.23.5-bookworm-slim AS ui
WORKDIR /src/ui
COPY ui/ ./
RUN --mount=type=secret,id=ca-bundle,required=false \
    if [ -f /run/secrets/ca-bundle ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca-bundle; fi; \
    npm ci && npm run build && test -f dist/index.html

FROM rust:1.97.0-bookworm AS build
# cargo-auditable writes the dependency list into the binary. SBOM tools
# and `cargo audit bin` read it. Its own layer stays in the cache.
ARG CARGO_AUDITABLE_VERSION=0.7.8
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=secret,id=ca-bundle,required=false \
    if [ -f /run/secrets/ca-bundle ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca-bundle; fi; \
    cargo install --locked --version "$CARGO_AUDITABLE_VERSION" cargo-auditable
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
COPY --from=ui /src/ui/dist ui/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    --mount=type=secret,id=ca-bundle,required=false \
    if [ -f /run/secrets/ca-bundle ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca-bundle; fi; \
    cargo auditable build --release --locked -p bembel \
    && cp target/release/bembel /bembel

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /bembel /usr/local/bin/bembel
USER nonroot:nonroot
EXPOSE 8080 9090
ENTRYPOINT ["/usr/local/bin/bembel"]
CMD ["server"]
