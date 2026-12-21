# The testnet producer image (render.testnet.yaml): the node built from this commit, the
# PostgreSQL client and the testnet scripts. The mainnet image is the Dockerfile at the root.
FROM rust:1.88-bookworm AS builder

WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src ./src
COPY mobile ./mobile
COPY config ./config

RUN cargo build --locked --release

FROM debian:bookworm-slim AS runtime

WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 postgresql-client \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/anet-private-mainnet /usr/local/bin/anet-private-mainnet
COPY config ./config
COPY scripts/devnet/schema.sql ./scripts/devnet/schema.sql
COPY scripts/testnet/testnet.env scripts/testnet/ledger.sh scripts/testnet/entrypoint.sh ./scripts/testnet/

RUN mkdir -p /var/data/anet/config /var/data/anet/data

ENV PORT=8080
EXPOSE 8080

CMD ["/app/scripts/testnet/entrypoint.sh"]
