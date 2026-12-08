# torrent-fish

[![License](https://img.shields.io/github/license/tweedge/torrent-fish)](https://github.com/tweedge/torrent-fish)
[![Pulls](https://img.shields.io/docker/pulls/tweedge/torrent-fish)](https://hub.docker.com/repository/docker/tweedge/torrent-fish)
[![Written By](https://img.shields.io/badge/written%20by-some%20nerd-red.svg)](https://chris.partridge.tech)
[![Follow author on Bluesky](https://img.shields.io/bluesky/followers/tweedge.net)](https://bsky.app/profile/tweedge.net)
[![Follow author on Mastodon](https://img.shields.io/mastodon/follow/108210086817505115?domain=https%3A%2F%2Fcybersecurity.theater)](https://cybersecurity.theater/@tweedge)

torrent-fish is a *metadata-only* BitTorrent peer built with libtorrent. It's designed to help keep magnet links which rely on [HTTP Seeding](https://wiki.vuze.com/w/HTTP_Seeding) healthy, without the overhead of running other peers or seeds.

Ok, you might think - but what's the point of a metadata-only peer?

### The Gap Between Magnets and HTTP Seeding

What? No way. You might have even used a magnet with an HTTP Seed before! Everything worked fine, right?

#### Scenario 1: Active Swarm + HTTP Seeds: Works!

A normal swarm with HTTP Seeds works well! It's economic, and helps diversify the content sources, and if the swam is healthy enough the HTTP Seed could even deactivate to save bandwidth. You can use a torrent or a magnet to start the download, and everything should work to get you that file quickly.

In the diagram below, make a quick note of the division between the original BitTorrent protocol and the two extensions providing functionality in this situation.

![Image 1](https://github.com/tweedge/torrent-fish/blob/main/diagrams/1_normal_swarm_with_http_seeds.png?raw=true)

#### Scenario 2: No Swarm + HTTP Seeds + You Get a Torrent: Works!

If you do manage to get the torrent metadata (by starting with the torrent), you can download the entire torrent's contents from the HTTP Seed, even with nobody else in the swarm. The torrent file tells your client exactly which files and byte ranges to request from the HTTP Seed, so it can serve the content directly.

![Image 2](https://github.com/tweedge/torrent-fish/blob/main/diagrams/2_client_has_torrent_with_only_http_seeds.png?raw=true)

#### Scenario 3: No Swarm + HTTP Seeds + You Get a Magnet: *Doesn't work!*

Now, the gap you might have seen in the above diagrams is very real: while the magnet specification ([BEP9](https://www.bittorrent.org/beps/bep_0009.html)) provides a mechanism for peers to retrieve a torrent's metadata from other peers, *neither it nor either HTTP Seeding extension ([BEP17](https://www.bittorrent.org/beps/bep_0017.html) and [BEP19](https://www.bittorrent.org/beps/bep_0019.html)) provide a mechanism to fetch the torrent metadata from the HTTP Seeds.*

So if client has a magnet and nobody is in the swarm to provision them with a copy of the torrent, they can't fetch any content and will stall. *This is very bad!*

![Image 3](https://github.com/tweedge/torrent-fish/blob/main/diagrams/3_client_has_magnet_with_only_http_seeds.png?raw=true)

*Note that magnets can include HTTP Seeds, but the inclusion of an HTTP Seed does **not** provide sufficient information for the torrent client to fetch the torrent metadata itself, and therefore the filenames/byte-ranges to request from that HTTP Seed are unknown to the client. This is why the download will stall if there are no peers or seeds in the swarm.*

#### Scenario 4: No Swarm + HTTP Seeds + You Get a Magnet + The Uploader Used torrent-fish: Everything is fixed!

So, torrent-fish provides a solution to scenario 3. If the swarm is reasonably expected to be empty *at least sometimes*, torrent-fish is a lightweight script which performs the only essential task of a peer in that swarm: provisioning new peers with torrent metadata. After the torrent metadata has been provisioned to the new peer, the peer can use the HTTP Seed(s) to retrieve the content itself.

torrent-fish intentionally does not download any pieces of the torrent, so it can maintain as small a footprint as possible - it ensures the *health* of HTTP Seeded torrents, not availability or speed. Because of this narrow focus, torrent-fish is cheap, easy, and reliable - in certain situations, it should even be *much* cheaper than running a full-time seed in a usual torrent client.

![Image 4](https://github.com/tweedge/torrent-fish/blob/main/diagrams/4_client_has_magnet_with_torrentfish_and_http_seeds.png?raw=true)

### Torrenting for Archivists

So, this seems... niche. In what situations is torrent-fish even relevant?

Well, BitTorrent is fantastically thrifty for large groups of people looking to share specific files online, with each contributing their own bandwidth and resources to provide the files to each other person who is requesting those files. The original uploader does not even bear exclusive (or even the majority) cost for distributing files, and popular torrents can live for years after the original uploader stopped seeding their own file.

That doesn't mean that BitTorrent is the economic choice for all situations, though. BitTorrent expects clients in swarms simultaneously to exchange files - as such, it's rarely a choice for archival storage. A seeder looking at the long term needs to be online all the time, with reasonable frequency (if permitted for their torrent's availability needs), or have some mechanism of determining when it needs to be woken up. These options are pricy, inconvenient, or both.

One way to address this is by using GetRight-style HTTP Seeding, which instructs torrent clients to treat certain HTTP or FTP sources as seeds for a given torrent. That way, no dedicated system is needed to serve the content of a torrent - especially if the HTTP Seed is using now-commodity object storage or a CDN - which can lower cost *in certain situations* compared to even the cheapest virtual machine serving the torrent 24/7.

*An aside: this is [how the Internet Archive distributes data via torrents](https://help.archive.org/help/archive-bittorrents/), they specifically use torrents + HTTP Seeds for the above reasons. A torrent file is provided for for downloads, which allows HTTP Seeds to be utilized, plus anyone else in the swarm can donate bandwidth to help distribute content. The Internet Archive does not provide magnets, as those cannot be converted to torrents without running a torrent client, which is expensive.*

But, torrents are not the best option for every situation - magnet links are much smaller and can be posted wherever text input is allowed, so they show up on many more websites than torrents do. For the rogue archivist, or for people passing data around on social websites (ex. social media, forums, etc.), magnets may be competitively convenient.

So, torrent-fish is certainly niche, but not useless.

### Usage

Generally, to get started with torrent-fish you should make a directory of torrents that need to have their metadata served. Providing torrent-fish with that directory plus the default options should work in the vast majority of cases:

```
% cargo run --release -- -l <directory_with_torrents>
```

or, using the published container:

```
% docker run --rm -p 6881:6881 -v /path/to/torrents:/opt -it tweedge/torrent-fish:latest
```

You can serve torrents from either a **local directory** of `.torrent` files, from one or more **RSS/Atom feeds**, or both. Feed torrents are downloaded and served by torrent-fish (they always resolve, since the metadata is held in memory), and re-read periodically so the served set tracks the feed.

```
# Local torrents only (the default container behavior)
% torrent-fish --load-path /srv/torrents

# An RSS feed only, refreshed every 15 minutes
% torrent-fish --rss https://example.com/mirror.xml --rss-refresh 900

# Both: a local directory plus two feeds
% torrent-fish -l /srv/torrents \
    --rss https://example.com/a.xml --rss https://example.com/b.xml
```

RSS behavior in detail:

* Feeds are read once at startup, then every `--rss-refresh` seconds (default 1 hour; `0` fetches once). Each `<item>`/`<entry>` with a `.torrent` enclosure (or `type="application/x-bittorrent"`) is downloaded and served.
* If a feed refresh **fails** (HTTP error, timeout, invalid XML, etc.), that feed's previously-served torrents are kept as-is - a transient outage never drops torrents you are already serving. Local torrents are always kept regardless of feeds.
* If a refresh **succeeds**, torrents the feed no longer advertises are removed from the session (local torrents are never removed). Torrents advertised by any other feed are kept.
* Every change is logged, e.g. `Added "..." (infohash) from <feed>`, `Removed torrent <infohash> (no longer in any feed)`, and per-feed summaries.
* **Safety:** feed contents are untrusted. Fetches are time- and size-bounded by configurable caps (`--rss-max-feed-bytes`, default 16 MiB per feed; `--rss-max-torrent-bytes`, default 4 MiB per `.torrent`; `--rss-max-items`, default 500 items acted on per feed), a response that does not look like RSS/Atom is rejected rather than treated as an empty feed, and by default connections to loopback/private/link-local/internal addresses are refused so a feed cannot be used to reach internal services (SSRF). Use `--rss-allow-private` only for trusted local mirrors. Note that when `--proxy-host` is set, the resolver checks the **proxy** address, so a loopback/private proxy requires `--rss-allow-private` as well (and, because the proxy performs the outbound request, the SSRF guard cannot inspect the ultimate target it reaches).

### Install (prebuilt release)

No Rust toolchain required. Grab the install script, which fetches the latest
Linux `amd64`/`arm64` release from GitHub, verifies it against the release's
`SHA256SUMS` when available, and installs the binary plus the one shared library
it needs:

```
% curl -fsSL https://raw.githubusercontent.com/tweedge/torrent-fish/main/scripts/install.sh | sh
```

It installs under `/usr/local` when run as root, otherwise under `~/.local`.
Override with environment variables:

```
% VERSION=v1.0.0 PREFIX=~/bin sh install.sh      # pin a version and prefix
% INSTALL_SERVICE=1 TORRENTS_DIR=~/torrents sh install.sh   # also set up systemd
```

The release tarball is self-contained apart from the host's baseline C/C++ and
OpenSSL runtime: it bundles `libtorrent-rasterbar` (the one library a stock
distro lacks) and points the binary at it with an `$ORIGIN` RUNPATH, so there is
no `libtorrent` package to install. Artifacts require **Ubuntu 22.04+ / Debian
12+** (glibc 2.35+, OpenSSL 3) and run on any such `amd64` or `arm64` host. To
build one yourself, see `scripts/release.Dockerfile` and
`scripts/build-release.sh`, which is the same path CI uses.

You can also download `torrent-fish-<version>-linux-<arch>.tar.gz` and its
`SHA256SUMS` directly from the [releases page](https://github.com/tweedge/torrent-fish/releases).

### Run without Docker (systemd)

The binary runs fine in the foreground — `torrent-fish -l /srv/torrents -p 6881`
— which works under any supervisor. For systemd, a hardened unit is provided in
[`deploy/torrent-fish.service`](deploy/torrent-fish.service):

```
% sudo install -m 0644 deploy/torrent-fish.service /etc/systemd/system/
% sudo systemctl daemon-reload
% sudo systemctl enable --now torrent-fish.service
% journalctl -u torrent-fish -f
```

The install script can also lay this out as a **user** service (`INSTALL_SERVICE=1`),
including overriding the torrents directory, port, and optional `RSS=` feeds.

The full option list is available with `--help`, grouped into sources, serving options, rate limits, and advanced settings:

```
% torrent-fish --help
Usage: torrent-fish [options]

A metadata-only BitTorrent peer that keeps HTTP-seeded magnets healthy.

  -h, --help                Show this help and exit.

SOURCES (provide at least one of --load-path / --rss):
  -l, --load-path=PATH      Directory of local .torrent files to serve.
                            Default: /opt (the container's mount point).
  -f, --rss=URL             RSS/Atom feed to read .torrent files from. May be
                            repeated for multiple feeds. Feed torrents are
                            downloaded and served, and refreshed periodically.
  --rss-refresh=SECONDS     How often to re-read feeds. 0 fetches once at
                            startup. Default: 3600 (1 hour).
  --rss-timeout=SECONDS     Per-request HTTP timeout for feeds and torrents.
                            Default: 30.

SERVING (all optional):
  -s, --save-path=PATH      Existing folder handed to libtorrent. Nothing is
                            downloaded into it. Default: /opt.
  -p, --port=PORT           Listening port. Default: 6881.
  -i, --listen-interface=IFACE
                            Interface for incoming connections. Default: 0.0.0.0.
  -o, --outgoing-interface=IFACE
                            Interface for outgoing connections.
  --connections-limit=N     Global limit on open connections. Default: 800.

RATE LIMITS (optional; 0 means unlimited):
  -d, --max-download-rate=KB/S
                            Maximum download rate in kB/s (metadata fetch only).
  -u, --max-upload-rate=KB/S
                            Maximum upload rate in kB/s (metadata serving).

ADVANCED (optional; change with care):
  -r, --proxy-host=HOST[:PORT]
                            Route HTTP through a proxy. Default port: 8080.
                            Note: with a proxy set, the proxy address itself is
                            checked by the SSRF guard.

  RSS safety (defaults are safe; feed contents are untrusted):
  --rss-allow-private       Allow feed/torrent URLs to reach loopback, private,
                            or internal addresses. Off by default: internal
                            targets are refused (SSRF protection). Enable only for
                            trusted local mirrors, or when the proxy is loopback
                            or on a private network.
  --rss-max-feed-bytes=N    Max bytes read from a feed document.
                            Default: 16777216 (16 MiB).
  --rss-max-torrent-bytes=N Max bytes read from a single .torrent.
                            Default: 4194304 (4 MiB).
  --rss-max-items=N         Max torrent items acted on from one feed.
                            Default: 500.

Examples:
  # Serve local torrents only
  torrent-fish --load-path /srv/torrents

  # Serve an RSS feed only, refreshing every 15 minutes
  torrent-fish --rss https://example.com/mirror.xml --rss-refresh 900

  # Serve local torrents and two feeds together
  torrent-fish -l /srv/torrents \
    --rss https://example.com/a.xml --rss https://example.com/b.xml
```

#### Efficiency

torrent-fish is written in Rust. The release binary is roughly a megabyte and, because the Rust standard library is statically linked, it has almost no runtime dependencies of its own (libtorrent and the C++ runtime are the only shared libraries; RSS support reuses the OpenSSL that libtorrent already links rather than bundling its own TLS stack). The `Dockerfile` produces a [distroless](https://github.com/GoogleContainerTools/distroless) image as a non-root user, so the runtime image contains only the binary and the libtorrent/C++ runtime it needs - no shell, package manager, or build toolchain. Distroless images keep the image small, give attackers far fewer tools to work with if they get in, and cut the noise from dependency scanners down to just what your application actually uses - see [this write-up on converting Python apps to distroless](https://chris.partridge.tech/2024/distroless-python-in-minutes/) for the details and tradeoffs. The distroless image is roughly 16 MB with 11 packages when built, and idles at a few MB of RAM.

`ci.yml` builds and tests the binary and proves the core invariant end-to-end (a magnet-only peer receives metadata while the peer downloads **zero payload bytes**). The test uses a real, vendored Big Buck Bunny torrent and the binary's own `--probe-metadata` mode as the peer, so it needs no Python or external torrent client. `docker.yml` builds the container image, verifies the same serve/no-payload behavior inside the container, and emits a security **SBOM** for the shipped image. `release.yml` builds self-contained Linux `amd64`/`arm64` tarballs on each native runner when a version tag is pushed. When run in a [Firecracker microVM](https://firecracker-microvm.github.io/) on [Fly](https://fly.io/), the entire torrent-fish instance consumes only a few MB of RAM and several KB/s of bandwidth, which fits comfortably inside a 256 MB machine.

#### Under the Hood

[libtorrent](https://www.libtorrent.org/) is a popular library that implements BitTorrent - you might use a BitTorrent client that also uses libtorrent, such as [Deluge](https://deluge-torrent.org/) or [qBittorrent](https://www.qbittorrent.org/). torrent-fish is a small Rust program that talks to libtorrent through a thin [CXX](https://cxx.rs/) bridge (`shim/`), applying a few simple settings to every torrent:

* Each piece's priority is set to 0 (do not download)
* `upload_mode` flag is enabled, so torrents are active but not downloading data
* `auto_managed` flag is disabled, so torrents should not enter a downloading state automatically

It should be possible to accomplish the desired results by using *either* setting the piece priorities *or* mucking about with the flags for each torrent, but I occasionally ran into issues where libtorrent would begin to request pieces (BitTorrent is supposed to download missing/corrupt pieces, after all!) and doing both doesn't seem to cause any problems.

This project started life as a Python script (a fork of François M.'s [retrieve.py](https://gist.github.com/francoism90/4db9efa5af546d831ca47208e58f3364), due to his clean usage of libtorrent's bindings) and was later ported to Rust for a smaller runtime footprint and memory use while keeping the same behavior. Rust was chosen over a pure-Rust BitTorrent implementation (e.g. rqbit) specifically to keep libtorrent's maturity and stability. The existing Rust libtorrent binding crates were either abandoned or missing the APIs torrent-fish needs (loading a `.torrent` file, per-piece priorities, and the upload/auto-manage flags), so the CXX bridge here exposes exactly that small surface.

For RSS feeds, torrents are downloaded as raw `.torrent` bytes, parsed and de-duplicated by info-hash inside the shim (`add_torrent` reports `added` vs `present`), and a small scheduler re-reads each feed on its interval. The feed parser (`src/rss.rs`) understands both RSS 2.0 and Atom, resolves relative enclosure URLs against the feed URL, and treats a failed refresh as "keep what we have" so transient errors never drop torrents that are already being served. Fetching is defensive by default: per-response size caps, a per-feed item cap, scheme and internal-address checks on every hop (including redirects), and a lenient entity decoder so a single malformed item (e.g. a stray `&nbsp;`) can never fail an entire feed.
