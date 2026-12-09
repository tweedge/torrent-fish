# Development

Internal design, build/release pipeline, and measurement notes for torrent-fish.
User-facing setup lives in the main [README](../README.md).

## Under the Hood

[libtorrent](https://www.libtorrent.org/) is a popular library that implements
BitTorrent - you might use a BitTorrent client that also uses libtorrent, such
as [Deluge](https://deluge-torrent.org/) or [qBittorrent](https://www.qbittorrent.org/).
torrent-fish is a small Rust program that talks to libtorrent through a thin
[CXX](https://cxx.rs/) bridge (`shim/`), applying a few simple settings to every
torrent:

* Each piece's priority is set to 0 (do not download)
* `upload_mode` flag is enabled, so torrents are active but not downloading data
* `auto_managed` flag is disabled, so torrents should not enter a downloading
  state automatically

It should be possible to accomplish the desired results by using *either*
setting the piece priorities *or* mucking about with the flags for each torrent,
but I occasionally ran into issues where libtorrent would begin to request
pieces (BitTorrent is supposed to download missing/corrupt pieces, after all!)
and doing both doesn't seem to cause any problems.

This project started life as a Python script (a fork of François M.'s
[retrieve.py](https://gist.github.com/francoism90/4db9efa5af546d831ca47208e58f3364),
due to his clean usage of libtorrent's bindings) and was later ported to Rust
for a smaller runtime footprint and memory use while keeping the same behavior.
Rust was chosen over a pure-Rust BitTorrent implementation (e.g. rqbit)
specifically to keep libtorrent's maturity and stability. The existing Rust
libtorrent binding crates were either abandoned or missing the APIs torrent-fish
needs (loading a `.torrent` file, per-piece priorities, and the
upload/auto-manage flags), so the CXX bridge here exposes exactly that small
surface.

For RSS feeds, torrents are downloaded as raw `.torrent` bytes, parsed and
de-duplicated by info-hash inside the shim (`add_torrent` reports `added` vs
`present`), and a small scheduler re-reads each feed on its interval. The feed
parser (`src/rss.rs`) understands both RSS 2.0 and Atom, resolves relative
enclosure URLs against the feed URL, and treats a failed refresh as "keep what
we have" so transient errors never drop torrents that are already being served.
Fetching is defensive by default: per-response size caps, a per-feed item cap,
scheme and internal-address checks on every hop (including redirects), and a
lenient entity decoder so a single malformed item (e.g. a stray `&nbsp;`) can
never fail an entire feed.

### Listening sockets

libtorrent's `listen_interfaces` setting takes a comma-separated list of
`host:port` entries. torrent-fish accepts a friendlier `--listen-interface`
value (e.g. `0.0.0.0,[::]`) and appends `:PORT` to each entry
(`build_listen_interfaces` in `src/main.rs`). The default is `0.0.0.0,[::]`,
i.e. dual-stack, for broad peer compatibility. Note that libtorrent sets
`IPV6_V6ONLY` on the sockets it opens, so a single `::` wildcard does **not**
also accept IPv4; listing both families explicitly is what makes dual-stack
work regardless of the host's `net.ipv6.bindv6only` sysctl.

## Efficiency

torrent-fish is written in Rust. The release binary is roughly a megabyte and,
because the Rust standard library is statically linked, it has almost no runtime
dependencies of its own (libtorrent and the C++ runtime are the only shared
libraries; RSS support reuses the OpenSSL that libtorrent already links rather
than bundling its own TLS stack). The `Dockerfile` produces a
[distroless](https://github.com/GoogleContainerTools/distroless) image as a
non-root user, so the runtime image contains only the binary and the
libtorrent/C++ runtime it needs - no shell, package manager, or build toolchain.
Distroless images keep the image small, give attackers far fewer tools to work
with if they get in, and cut the noise from dependency scanners down to just
what your application actually uses - see
[this write-up on converting Python apps to distroless](https://chris.partridge.tech/2024/distroless-python-in-minutes/)
for the details and tradeoffs. The distroless image is roughly 16 MB with 11
packages when built, and idles at a few MB of RAM.

When run in a [Firecracker microVM](https://firecracker-microvm.github.io/) on
[Fly](https://fly.io/), the entire torrent-fish instance consumes only a few MB
of RAM and several KB/s of bandwidth, which fits comfortably inside a 256 MB
machine.

## CI and release pipeline

`ci.yml` builds and tests the binary and proves the core invariant end-to-end (a
magnet-only peer receives metadata while the peer downloads **zero payload
bytes**). The test uses a real, vendored Big Buck Bunny torrent and the binary's
own `--probe-metadata` mode as the peer, so it needs no Python or external
torrent client. `docker.yml` builds the container image, verifies the same
serve/no-payload behavior inside the container, and emits a security **SBOM**
for the shipped image.

`release.yml` builds self-contained Linux `amd64`/`arm64` tarballs on each
native runner when a version tag (`vX.Y.Z`) is pushed, and publishes them plus a
`SHA256SUMS` to a GitHub release. Suffixed tags (`-beta`, `-rc`, `-alpha`, or any
non-plain `vX.Y.Z`) publish as prereleases.

### Building a release / the bundled library

torrent-fish links `libtorrent-rasterbar` (C++), so it can't be a fully-static
musl binary. The release bundles **only** `libtorrent-rasterbar` - the one
library a stock distro lacks - and points the binary at it with an
`$ORIGIN/../lib/torrent-fish` RUNPATH (set in `build.rs`). Everything else
(libssl3, libcrypto3, libstdc++, libgcc, libc, libm) comes from the host, so we
don't ship a private, unpatched copy of OpenSSL. Artifacts therefore target
**Ubuntu 22.04+ / Debian 12+** (glibc 2.35+, OpenSSL 3) on `amd64` or `arm64`.

Build reproducibly with the same path CI uses:

```sh
docker build -f scripts/release.Dockerfile -t torrent-fish-release .
mkdir -p dist
docker run --rm -e VERSION=v0.1.0 -v "$PWD/dist:/out" torrent-fish-release
# -> dist/torrent-fish-v0.1.0-linux-<arch>.tar.gz
```

`scripts/build-release.sh` does the actual staging (binary + bundled libtorrent,
arch verification, tarball) and is also usable directly on a host that already
has the toolchain and `libtorrent-rasterbar-dev`.
