#!/usr/bin/env bash
# Build a self-contained torrent-fish release tarball for one architecture.
#
# torrent-fish links libtorrent-rasterbar, which most hosts do not have, so the
# release bundles that single shared library inside the tarball and points the
# binary at it with an $ORIGIN/../lib/torrent-fish RUNPATH (set in build.rs).
# Everything else it needs (libssl3, libcrypto3, libstdc++, libgcc, libc, libm)
# ships with any Ubuntu 22.04+ / Debian 12+ system, so we rely on the host for
# those rather than bundling a private, unpatched copy of security-sensitive
# OpenSSL. This means an artifact built here only runs on hosts with a glibc and
# OpenSSL 3 at least as new as the build image (see .github/workflows/release.yml).
#
# Layout inside the tarball (matches the install script and RUNPATH):
#   torrent-fish-vX.Y.Z-linux-<arch>/bin/torrent-fish
#   torrent-fish-vX.Y.Z-linux-<arch>/lib/torrent-fish/libtorrent-rasterbar.so.*
#
# Usage:  scripts/build-release.sh [arch]
#   arch defaults to the host's uname -m mapping (amd64 / arm64).
# Env:    OUT_DIR   output directory (default: dist)
#         VERSION   version string baked into the tarball name (default: git)
set -euo pipefail

cd "$(dirname "$0")/.."

OUT_DIR="${OUT_DIR:-dist}"
# Refuse dangerous output dirs: we clear it before writing (as root in CI/docker),
# so OUT_DIR must not resolve to root, the repo checkout, or an ancestor of it.
# Resolve to an absolute, normalized path (realpath -m tolerates non-existent
# dirs) rather than guessing from string shape.
if command -v realpath >/dev/null 2>&1; then
  abs_out="$(realpath -m -- "$OUT_DIR")"
  abs_repo="$(realpath -m -- "$PWD")"
  case "$abs_out" in
    "/" | "$abs_repo")
      echo "refusing unsafe OUT_DIR '$OUT_DIR' (resolves to '$abs_out')" >&2; exit 1 ;;
  esac
  # Also refuse if the target is an ancestor of the checkout (wiping it would
  # take the repo with it), e.g. OUT_DIR=/home/user when the repo is under it.
  case "$abs_repo/" in
    "$abs_out"/*)
      echo "refusing unsafe OUT_DIR '$OUT_DIR' (ancestor of repo '$abs_out')" >&2; exit 1 ;;
  esac
else
  # Fallback heuristic when realpath is unavailable.
  norm="$(printf '%s' "$OUT_DIR" | sed 's#^\./##; s#/*$##')"
  case "$norm" in
    "" | . | .. | / | *..*)
      echo "refusing unsafe OUT_DIR '$OUT_DIR' (resolves to '$norm')" >&2; exit 1 ;;
  esac
fi
# Clean the output dir but do not remove it: it is often a bind mount (CI, docker).
rm -rf "${OUT_DIR:?}"/* 2>/dev/null || true
mkdir -p "$OUT_DIR"

VERSION="${VERSION:-$(git describe --tags --always --dirty 2>/dev/null || echo dev)}"

host_arch="$(uname -m)"
case "$host_arch" in
  x86_64 | amd64) default_arch=amd64 ;;
  aarch64 | arm64) default_arch=arm64 ;;
  *) echo "unsupported build arch '$host_arch' (need x86_64 or aarch64)" >&2; exit 1 ;;
esac
ARCH="${1:-$default_arch}"

echo "building torrent-fish ${VERSION} for linux/${ARCH}..."
cargo build --release --locked --bin torrent-fish

# The [arch] argument only names the tarball; make sure the binary really is
# that architecture (catches cross-build/environment mistakes).
case "$ARCH" in
  amd64) want_machine="x86-64" ;;
  arm64) want_machine="aarch64" ;;
  *) echo "unsupported arch '$ARCH' (need amd64 or arm64)" >&2; exit 1 ;;
esac
if command -v file >/dev/null 2>&1; then
  got_machine="$(file -b target/release/torrent-fish | grep -oE 'x86-64|aarch64' | head -1)"
  [ "$got_machine" = "$want_machine" ] \
    || { echo "binary arch '$got_machine' does not match requested '$want_machine'" >&2; exit 1; }
  echo "ok: binary arch is ${got_machine}"
else
  echo "note: 'file' not found; skipping binary arch verification" >&2
fi

name="torrent-fish-${VERSION}-linux-${ARCH}"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
pkg="${stage}/${name}"
mkdir -p "${pkg}/bin" "${pkg}/lib/torrent-fish"

cp target/release/torrent-fish "${pkg}/bin/torrent-fish"
chmod +x "${pkg}/bin/torrent-fish"

# Bundle only libtorrent-rasterbar: the one library a stock distro lacks.
# Resolve the real file (not the dev symlink) from the linker's search path.
lt_path="$(ldd target/release/torrent-fish | awk '/libtorrent-rasterbar/ {print $3; exit}')"
if [ -z "${lt_path}" ] || [ ! -f "${lt_path}" ]; then
  echo "could not locate libtorrent-rasterbar via ldd; is it installed?" >&2
  exit 1
fi
lt_real="$(realpath "${lt_path}")"
lt_base="$(basename "${lt_real}")"
cp "${lt_real}" "${pkg}/lib/torrent-fish/${lt_base}"
# The binary's DT_NEEDED is the SONAME (libtorrent-rasterbar.so.2.0). Make sure a
# matching name exists in the bundle, even if the real file is .so.2.0.5.
soname="$(basename "$(readelf -d "${lt_real}" | awk '/SONAME/ {gsub(/[\[\]]/,""); print $NF; exit}')")"
if [ -n "${soname}" ] && [ "${soname}" != "${lt_base}" ]; then
  ln -sf "${lt_base}" "${pkg}/lib/torrent-fish/${soname}"
fi

# Sanity check: with no LD_LIBRARY_PATH the binary must resolve libtorrent from
# the bundle via its $ORIGIN RUNPATH, so the tarball is genuinely self-contained.
resolved="$(LD_LIBRARY_PATH="" ldd "${pkg}/bin/torrent-fish" | awk '/libtorrent-rasterbar/ {print $3; exit}')"
resolved_real="$(realpath "${resolved}" 2>/dev/null || echo "${resolved}")"
case "${resolved_real}" in
  "$(realpath "${pkg}/lib/torrent-fish")"/*)
    echo "ok: libtorrent resolves from bundle" ;;
  *) echo "error: libtorrent did not resolve from the bundle (got '${resolved_real}')" >&2; exit 1 ;;
esac

tar -C "$stage" -czf "${OUT_DIR}/${name}.tar.gz" "$name"
echo "wrote ${OUT_DIR}/${name}.tar.gz"
