# Build environment for self-contained torrent-fish release tarballs.
#
# Pinned to Ubuntu 22.04 (glibc 2.35, OpenSSL 3) so the artifacts run on that
# generation of distro and newer — including the aarch64 Ubuntu hosts this is
# commonly deployed to. Bumping this base raises the minimum supported host.
#
# Build and use (the source tree is baked in; artifacts land in the mounted
# /out directory). This is the same path CI uses, so it is reproducible locally:
#
#   docker build -f scripts/release.Dockerfile -t torrent-fish-release .
#   mkdir -p dist
#   docker run --rm -e VERSION=v0.1.0 -v "$PWD/dist:/out" torrent-fish-release
#
# build-release.sh writes dist/torrent-fish-<version>-linux-<arch>.tar.gz.
FROM ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      libtorrent-rasterbar-dev libboost-system-dev libssl-dev \
      pkg-config build-essential cmake curl ca-certificates git file \
    && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal
ENV PATH=/root/.cargo/bin:$PATH

WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY shim ./shim
COPY scripts ./scripts

# Warm the dependency cache so only torrent-fish itself recompiles per release.
RUN cargo build --release --locked

ENV OUT_DIR=/out
ENTRYPOINT ["bash", "scripts/build-release.sh"]
