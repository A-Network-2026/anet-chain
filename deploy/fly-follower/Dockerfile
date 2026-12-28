# ANET Core read-only mainnet follower for Fly.io (app anet-mainnet-follower, follower.a-network.net).
# It holds no keys and no secrets: it downloads and verifies the published chain, then follows sealed blocks.
# Anyone can run the same image: see README.md.
FROM ubuntu:24.04

# The newest ANET Core release (it needs glibc 2.39, hence Ubuntu 24.04). The checksum is the release's SHA256SUMS
# line for this asset; the build stops if the download differs.
ARG ANET_VERSION=v0.12.1
ARG ANET_SHA256=9c7bc2af89949e42d5d3f6e267426c3bb84740e56aece9645ecc4fa57b2044a9

RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates curl nginx; \
    curl -fsSL --retry 3 -o /tmp/anet.tgz \
      "https://github.com/A-Network-2026/anet-chain/releases/download/${ANET_VERSION}/anet-core-${ANET_VERSION}-linux-x86_64.tar.gz"; \
    echo "${ANET_SHA256}  /tmp/anet.tgz" | sha256sum -c -; \
    tar -xzf /tmp/anet.tgz -C /usr/local/bin ./anet-private-mainnet; \
    rm /tmp/anet.tgz; \
    apt-get purge -y curl; apt-get autoremove -y; rm -rf /var/lib/apt/lists/*; \
    useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin anet; \
    /usr/local/bin/anet-private-mainnet --version

COPY nginx.conf /etc/nginx/nginx.conf
COPY entrypoint.sh /usr/local/bin/anet-follower
RUN chmod 0755 /usr/local/bin/anet-follower && nginx -t

EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/anet-follower"]
