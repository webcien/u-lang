# syntax=docker/dockerfile:1

# Build from the repository root so Cargo can resolve the workspace and
# compile-time embedded resources referenced by `compiler/`:
#   docker build -f registry/Dockerfile -t u-registry:latest .

FROM rust:slim-bookworm AS builder

WORKDIR /src

# Copy workspace manifests first for dependency resolution.
COPY Cargo.toml Cargo.lock ./
COPY compiler/Cargo.toml compiler/Cargo.toml
COPY registry/Cargo.toml registry/Cargo.toml
COPY lsp/Cargo.toml lsp/Cargo.toml
COPY dap/Cargo.toml dap/Cargo.toml

# Stub unselected workspace members so Cargo workspace resolution succeeds
# without copying unrelated source trees.
RUN mkdir -p lsp/src dap/src \
    && printf 'fn main() {}\n' > lsp/src/main.rs \
    && printf 'fn main() {}\n' > dap/src/main.rs

# Copy only the source crates required by u-registry and the files embedded
# via `include_str!` inside `compiler/src/` (ai_assistant.rs, mcp.rs).
COPY compiler/src compiler/src
COPY registry/src registry/src
COPY docs/CHEATSHEET.md docs/ERROR_CODES.md docs/ul.toml.schema.json docs/
COPY llms.txt ./

RUN cargo build --release --locked -p u-registry

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 uregistry \
    && useradd --system --uid 10001 --gid uregistry --no-create-home --shell /usr/sbin/nologin uregistry \
    && mkdir -p /data \
    && chown -R uregistry:uregistry /data \
    && chmod 0750 /data

COPY --from=builder /src/target/release/u-registry /usr/local/bin/u-registry

WORKDIR /data
VOLUME ["/data"]
EXPOSE 7878

USER uregistry:uregistry

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:7878/health || exit 1

ENTRYPOINT ["/usr/local/bin/u-registry"]
CMD ["--addr", "0.0.0.0:7878", "--data-dir", "/data"]
