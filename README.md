# torrent-fish

[![License](https://img.shields.io/github/license/tweedge/torrent-fish)](https://github.com/tweedge/torrent-fish) [![Pulls](https://img.shields.io/docker/pulls/tweedge/torrent-fish)](https://hub.docker.com/repository/docker/tweedge/torrent-fish) [![Written By](https://img.shields.io/badge/written%20by-some%20nerd-red.svg)](https://chris.partridge.tech) [![Follow author on Bluesky](https://img.shields.io/bluesky/followers/tweedge.net)](https://bsky.app/profile/tweedge.net) [![Follow author on Mastodon](https://img.shields.io/mastodon/follow/108210086817505115?domain=https%3A%2F%2Fcybersecurity.theater)](https://cybersecurity.theater/@tweedge)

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

## Quick start

torrent-fish serves the metadata of torrents you give it, either from a **local directory** of `.torrent` files or from one or more **RSS/Atom feeds**. Pick whichever is easiest for you.

By default it listens on TCP **6881** on **both IPv4 and IPv6** (dual-stack), so clients on either family can reach it. Open/forward port 6881 (TCP, and UDP if you want DHT) to the host.

### Docker

```sh
docker run --rm \
  -p 6881:6881 -p 6881:6881/udp \
  -v /path/to/torrents:/opt \
  tweedge/torrent-fish:latest
```

That serves every `.torrent` in `/path/to/torrents`. To serve RSS feeds instead of (or in addition to) a local directory, pass the same flags you'd use on the command line:

```sh
docker run --rm -p 6881:6881 \
  tweedge/torrent-fish:latest \
  --rss https://example.com/mirror.xml --rss-refresh 900
```

### Prebuilt binary

No Rust toolchain needed. One line installs the latest Linux `amd64`/`arm64` release (binary plus the one shared library it needs) under `/usr/local` when run as root, or `~/.local` otherwise:

```sh
curl -fsSL https://raw.githubusercontent.com/tweedge/torrent-fish/main/scripts/install.sh | sh
```

Then just run it:

```sh
torrent-fish -l /srv/torrents                      # a directory of .torrent files
torrent-fish --rss https://example.com/mirror.xml  # an RSS/Atom feed
```

The install script accepts a few environment variables:

```sh
VERSION=v1.0.0 sh install.sh                 # pin a version
PREFIX=~/bin sh install.sh                   # choose the install prefix
INSTALL_SERVICE=1 sh install.sh              # also set up a systemd user service
```

Prebuilt releases run on **Ubuntu 22.04+ / Debian 12+** (glibc 2.35+, OpenSSL 3) on `amd64` or `arm64`; the tarball bundles `libtorrent-rasterbar`, so there is nothing else to install. You can also grab `torrent-fish-<version>-linux-<arch>.tar.gz` and its `SHA256SUMS` from the [releases page](https://github.com/tweedge/torrent-fish/releases).

### Running as a service

The binary runs fine in the foreground under any supervisor. A hardened systemd unit is provided in [`deploy/torrent-fish.service`](deploy/torrent-fish.service):

```sh
sudo install -m 0644 deploy/torrent-fish.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now torrent-fish.service
journalctl -u torrent-fish -f
```

## Configuration

### Sources

Serve a **local directory** of `.torrent` files, one or more **RSS/Atom feeds**, or both:

```sh
torrent-fish -l /srv/torrents                                  # local torrents
torrent-fish --rss https://example.com/mirror.xml              # a feed
torrent-fish -l /srv/torrents \
  --rss https://example.com/a.xml --rss https://example.com/b.xml
```

Feeds are read once at startup, then every `--rss-refresh` seconds (default 3600; `0` fetches once). Each item with a `.torrent` enclosure (or `type="application/x-bittorrent"`) is downloaded and served. A **failed** refresh keeps that feed's already-served torrents (a transient outage never drops what you serve); a **successful** refresh removes torrents the feed no longer lists. Local torrents are never removed.

Feeds are treated as untrusted: fetches are size- and time-bounded (`--rss-max-feed-bytes`, `--rss-max-torrent-bytes`, `--rss-max-items`), and by default loopback/private/internal addresses are refused so a feed can't be used to reach internal services (SSRF). Use `--rss-allow-private` only for trusted local mirrors.

### Networking

`-p`/`--port` sets the port (default `6881`). `-i`/`--listen-interface` takes a comma-separated list of interfaces/addresses and listens on all of them; the default `0.0.0.0,[::]` is dual-stack. Common choices:

```sh
torrent-fish -i 0.0.0.0      # IPv4 only
torrent-fish -i ::           # IPv6 only
torrent-fish -i 0.0.0.0,[::] # both (the default)
```

Everything else (rate limits, connection limits, proxies, save path) is in the full option list: run `torrent-fish --help`.

### Logging

By default torrent-fish is quiet: it logs which torrents it serves at startup and otherwise stays silent, so logs don't grow per client. Two opt-in levels help with observability and debugging:

```sh
torrent-fish -l /srv/torrents --verbose   # log each client that downloads metadata
torrent-fish -l /srv/torrents --debug     # + client connections and other libtorrent events
```

`--verbose` (`-v`) adds one line each time a client pulls a torrent's metadata (`A client downloaded metadata for "..."`). `--debug` additionally logs incoming/outgoing client connections and other libtorrent events useful for diagnosing networking/reachability. Debug is very noisy — leave it off in normal use.

## Building from source, internals, and releasing

See [DEVELOPMENT.md](DEVELOPMENT.md) for the architecture (the CXX libtorrent bridge, the metadata-only settings), the release/build pipeline and the bundled-library design, runtime footprint, and CI. To build and run from a checkout:

```sh
cargo run --release -- -l /path/to/torrents
```

## License

MIT — see [LICENSE](LICENSE).
