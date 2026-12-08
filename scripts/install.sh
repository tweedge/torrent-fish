#!/bin/sh
# Installs a precompiled torrent-fish release on Linux (amd64 or arm64), and
# optionally sets it up to run as a systemd service.
#
#   curl -fsSL https://raw.githubusercontent.com/tweedge/torrent-fish/main/scripts/install.sh | sh
#
# The tarball bundles the one library torrent-fish needs that a normal distro
# lacks (libtorrent-rasterbar); everything else comes from the host. It runs on
# Ubuntu 22.04+ / Debian 12+ (glibc 2.35+, OpenSSL 3). No Rust toolchain or
# libtorrent install is required.
#
# Environment variables:
#   VERSION=vX.Y.Z        release tag to install (default: latest)
#   PREFIX=/usr/local     install prefix; binary -> $PREFIX/bin,
#                         bundled libs -> $PREFIX/lib/torrent-fish
#                         (default: /usr/local as root, ~/.local otherwise)
#   INSTALL_SERVICE=1     also install + enable a systemd *user* service
#   TORRENTS_DIR=~/torrents  directory of .torrent files to serve (service)
#   PORT=6881             listening port (service)
#   RSS=URL               optional RSS/Atom feed to serve (service; repeatable
#                         via comma-separated URLs)
#   SAVE_PATH=            optional --save-path handed to libtorrent (service)
set -e

REPO="tweedge/torrent-fish"
VERSION="${VERSION:-latest}"

say() { echo "torrent-fish install: $*"; }
die() {
  echo "torrent-fish install: $*" >&2
  exit 1
}
need() {
  command -v "$1" >/dev/null 2>&1 || die "this script needs '$1', which isn't on your PATH"
}
need curl
need tar

os="$(uname -s)"
[ "$os" = "Linux" ] || die "unsupported OS '$os'. torrent-fish releases are Linux-only; grab one manually from https://github.com/${REPO}/releases"

arch="$(uname -m)"
case "$arch" in
  x86_64 | amd64) arch=amd64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *) die "unsupported architecture '$arch'. Only amd64 and arm64 releases are built; see https://github.com/${REPO}/releases" ;;
esac

if [ "$VERSION" = "latest" ]; then
  say "checking for the latest release..."
  VERSION="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
    | grep -o '"tag_name": *"[^"]*"' | head -1 | cut -d '"' -f4)"
  [ -n "$VERSION" ] || die "could not determine the latest release from the GitHub API (set VERSION=vX.Y.Z to skip this)"
fi

asset="torrent-fish-${VERSION}-linux-${arch}.tar.gz"
url="https://github.com/${REPO}/releases/download/${VERSION}/${asset}"

if [ -z "${PREFIX:-}" ]; then
  if [ "$(id -u)" = "0" ] || [ -w /usr/local/bin ]; then
    PREFIX=/usr/local
  else
    PREFIX="${HOME}/.local"
  fi
fi
BIN_DIR="${PREFIX}/bin"
LIB_DIR="${PREFIX}/lib/torrent-fish"

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT INT TERM

say "downloading ${url}"
curl -fsSL "$url" -o "${tmpdir}/${asset}" \
  || die "download failed - is '${VERSION}' a real release with a linux/${arch} build?"

# Verify against the release's SHA256SUMS when it is available (best effort).
if curl -fsSL "https://github.com/${REPO}/releases/download/${VERSION}/SHA256SUMS" \
     -o "${tmpdir}/SHA256SUMS" 2>/dev/null; then
  if command -v sha256sum >/dev/null 2>&1; then
    # SHA256SUMS entries are conventionally "./name"; strip any leading ./ on
    # both sides so the match is not silently skipped.
    expected="$(awk -v a="${asset}" '{n=$2; sub(/^\.\//,"",n); if(n==a){print $1; exit}}' "${tmpdir}/SHA256SUMS")"
    if [ -n "$expected" ]; then
      actual="$(sha256sum "${tmpdir}/${asset}" | awk '{print $1}')"
      [ "$expected" = "$actual" ] || die "checksum mismatch for ${asset}"
      say "checksum ok"
    else
      say "note: ${asset} not listed in SHA256SUMS; skipping checksum check"
    fi
  fi
fi

tar -C "$tmpdir" -xzf "${tmpdir}/${asset}"
pkg="${tmpdir}/torrent-fish-${VERSION}-linux-${arch}"
[ -x "${pkg}/bin/torrent-fish" ] || die "archive did not contain bin/torrent-fish"

mkdir -p "$BIN_DIR" "$LIB_DIR"
mv "${pkg}/bin/torrent-fish" "${BIN_DIR}/torrent-fish"
chmod +x "${BIN_DIR}/torrent-fish"
# Replace any previous bundled libtorrent with this release's copy.
rm -f "${LIB_DIR}"/libtorrent-rasterbar.so.*
cp -a "${pkg}/lib/torrent-fish/." "$LIB_DIR/"

say "installed ${VERSION} to ${BIN_DIR}/torrent-fish (libs in ${LIB_DIR})"

case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) say "note: ${BIN_DIR} isn't on your PATH. Add it, e.g.: export PATH=\"${BIN_DIR}:\$PATH\"" ;;
esac

# --- Optional: install and enable a systemd user service. --------------------
if [ "${INSTALL_SERVICE:-0}" = "1" ]; then
  need systemctl
  TORRENTS_DIR="${TORRENTS_DIR:-${HOME}/torrents}"
  PORT="${PORT:-6881}"
  mkdir -p "$TORRENTS_DIR"

  # torrent-fish exits non-zero when there is nothing to serve (no local
  # torrents and no feeds), and Restart=always would then crash-loop forever.
  # Refuse to install a service that is guaranteed to do that. Match the binary's
  # behavior: it scans the load path recursively, so look recursively here too.
  if [ -z "${RSS:-}" ] && [ -z "$(find "$TORRENTS_DIR" -name '*.torrent' -print -quit 2>/dev/null)" ]; then
    die "refusing to install a service: ${TORRENTS_DIR} has no .torrent files and RSS is unset.
       Put .torrent files in ${TORRENTS_DIR} (subdirectories are fine), or pass RSS=<feed-url>.
       (Without sources torrent-fish exits 1 and the unit would restart-loop.)"
  fi

  # Spaces in any interpolated path would corrupt the generated unit; fail early
  # with a clear message. '%' is legal (e.g. percent-encoded RSS URLs) but must be
  # escaped as '%%' in a unit file, which we do when writing it below.
  for v in "$BIN_DIR" "$TORRENTS_DIR" "${SAVE_PATH:-}"; do
    case "$v" in
      *' '*) die "paths with spaces are not supported by the generated unit (got: '$v'); set PREFIX/TORRENTS_DIR without spaces" ;;
    esac
  done
  case "${RSS:-}" in
    *' '*) die "RSS feed URLs must not contain spaces (got: '$RSS')" ;;
  esac
  esc() { printf '%s' "$1" | sed 's/%/%%/g'; }

  unit_dir="${HOME}/.config/systemd/user"
  mkdir -p "$unit_dir"

  # Build the ExecStart flag list (local dir always; optional RSS feeds).
  flags="-l ${TORRENTS_DIR} -p ${PORT}"
  [ -n "${SAVE_PATH:-}" ] && flags="${flags} -s ${SAVE_PATH}"
  if [ -n "${RSS:-}" ]; then
    old_ifs="$IFS"
    IFS=','
    for feed in $RSS; do
      flags="${flags} --rss ${feed}"
    done
    IFS="$old_ifs"
  fi
  exec_start="$(esc "${BIN_DIR}/torrent-fish ${flags}")"

  cat > "${unit_dir}/torrent-fish.service" <<EOF
[Unit]
Description=torrent-fish metadata-only BitTorrent peer
Documentation=https://github.com/${REPO}
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=${exec_start}
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
EOF

  systemctl --user daemon-reload || die "systemctl --user failed; is this a systemd user session?"
  systemctl --user enable --now torrent-fish.service

  # Keep the user service running without an active login (best effort; may
  # require sudo on some systems).
  if ! loginctl enable-linger "$(id -un)" 2>/dev/null; then
    say "note: could not enable linger; the service may stop when you log out."
    say "      run: sudo loginctl enable-linger $(id -un)"
  fi

  say "service 'torrent-fish' enabled and started"
  say "  serve dir : ${TORRENTS_DIR}"
  say "  port      : ${PORT}"
  say "  status    : systemctl --user status torrent-fish"
  say "  logs      : journalctl --user -u torrent-fish -f"
fi
