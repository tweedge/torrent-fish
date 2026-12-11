#include "torrent_fish_shim.h"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/settings_pack.hpp>
#include <libtorrent/torrent_flags.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/version.hpp>

#include <chrono>
#include <cstdint>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_set>
#include <vector>

namespace torrentfish {

namespace lt = libtorrent;

// Best-available info hash as 40 lowercase hex characters. v1 torrents use
// their SHA-1 hash; v2-only torrents use the first 20 bytes of the SHA-256
// hash, matching how magnet links carry a truncated v2 btih.
static std::string info_hash_hex(lt::info_hash_t const& ih) {
  static const char* digits = "0123456789abcdef";
  std::string out(40, '0');
  char const* raw = nullptr;
  if (ih.has_v1()) {
    raw = ih.v1.data();
  } else if (ih.has_v2()) {
    raw = ih.v2.data();
  } else {
    return out;
  }
  for (int i = 0; i < 20; ++i) {
    auto byte = static_cast<unsigned char>(raw[i]);
    out[static_cast<std::size_t>(i) * 2] = digits[byte >> 4];
    out[static_cast<std::size_t>(i) * 2 + 1] = digits[byte & 0x0f];
  }
  return out;
}

struct Session::Impl {
  lt::session session;
  bool has_torrent = false;
  int log_level = 0;
  // Tracks (infohash, peer-endpoint) pairs we have already reported as
  // "served metadata", so a single client's multi-piece metadata download is
  // announced once, not once per piece. A different client (or the same client
  // reconnecting later) is reported again, since the key includes the endpoint.
  std::unordered_set<std::string> served_peers;
  Impl(const lt::settings_pack& sp, int level) : session(sp), log_level(level) {}
};

// Build a stable key for "this peer pulled metadata for this torrent". Keyed on
// the info hash (not the name) so identically-named torrents never collide.
static std::string served_key(std::string const& infohash, lt::tcp::endpoint const& ep) {
  std::ostringstream os;
  os << infohash << '@' << ep;
  return os.str();
}

static lt::settings_pack build_settings_pack(
    rust::Str user_agent, rust::Str listen_interfaces,
    std::int64_t download_rate_limit, std::int64_t upload_rate_limit,
    std::int64_t connections_limit, rust::Str outgoing_interfaces,
    bool has_proxy, rust::Str proxy_hostname, std::uint16_t proxy_port,
    int log_level) {
  lt::settings_pack sp;

  sp.set_str(lt::settings_pack::user_agent, std::string(user_agent));
  sp.set_str(lt::settings_pack::listen_interfaces, std::string(listen_interfaces));
  sp.set_int(lt::settings_pack::download_rate_limit,
             static_cast<int>(download_rate_limit));
  sp.set_int(lt::settings_pack::upload_rate_limit,
             static_cast<int>(upload_rate_limit));
  sp.set_int(lt::settings_pack::connections_limit,
             static_cast<int>(connections_limit));
  sp.set_str(lt::settings_pack::dht_bootstrap_nodes,
             "router.bittorrent.com:6881,dht.transmissionbt.com:6881,"
             "router.utorrent.com:6881,");
  sp.set_str(lt::settings_pack::outgoing_interfaces, std::string(outgoing_interfaces));
  sp.set_bool(lt::settings_pack::announce_to_all_tiers, true);
  sp.set_bool(lt::settings_pack::announce_to_all_trackers, true);
  sp.set_int(lt::settings_pack::auto_manage_interval, -1);
  sp.set_int(lt::settings_pack::auto_scrape_interval, 1800);
  sp.set_int(lt::settings_pack::auto_scrape_min_interval, 300);
  sp.set_int(lt::settings_pack::max_failcount, 1);
  sp.set_int(lt::settings_pack::aio_threads, 8);
  sp.set_int(lt::settings_pack::checking_mem_usage, 2048);
  sp.set_bool(lt::settings_pack::enable_upnp, false);

  // Alert mask by verbosity. Quiet (default) keeps libtorrent's default
  // (error_notification only) so there are no per-client logs.
  //
  // Verbose only needs peer_log: the single event "we handed metadata to a
  // client" is a peer_log UT_METADATA outgoing message. We enable that category
  // and (in pop_alerts) emit *only* that event, so output stays one line per
  // client download even though the category itself is chatty internally.
  //
  // Debug adds peer/connect/tracker/status for reachability + network triage.
  auto mask = lt::alert_category::error;
  if (log_level >= 1) {
    mask |= lt::alert_category::peer_log;
  }
  if (log_level >= 2) {
    mask |= lt::alert_category::peer | lt::alert_category::connect |
            lt::alert_category::tracker | lt::alert_category::status;
  }
  sp.set_int(lt::settings_pack::alert_mask, mask);

  if (has_proxy) {
    sp.set_str(lt::settings_pack::proxy_hostname, std::string(proxy_hostname));
    sp.set_int(lt::settings_pack::proxy_type, lt::settings_pack::http);
    sp.set_int(lt::settings_pack::proxy_port, static_cast<int>(proxy_port));
  }
  return sp;
}

Session::Session(rust::Str user_agent, rust::Str listen_interfaces,
                 std::int64_t download_rate_limit, std::int64_t upload_rate_limit,
                 std::int64_t connections_limit, rust::Str outgoing_interfaces,
                 bool has_proxy, rust::Str proxy_hostname, std::uint16_t proxy_port,
                 int log_level)
    : impl_(std::make_unique<Impl>(build_settings_pack(
          user_agent, listen_interfaces, download_rate_limit, upload_rate_limit,
          connections_limit, outgoing_interfaces, has_proxy, proxy_hostname,
          proxy_port, log_level), log_level)) {}

Session::~Session() = default;

rust::String Session::add_torrent(rust::Slice<const std::uint8_t> data,
                                  rust::Str save_path) {
  // Reject empty input (no buffer to parse) and anything that would overflow the
  // int length libtorrent expects. Remote torrents are already size-capped in
  // Rust, but local files are not, so this is the last line of defense.
  if (data.empty() || data.size() > static_cast<std::size_t>(INT32_MAX)) {
    throw std::runtime_error("torrent data empty or too large");
  }
  auto const* buf = reinterpret_cast<char const*>(data.data());
  auto ti = std::make_shared<lt::torrent_info>(buf, static_cast<int>(data.size()));

  lt::info_hash_t const info_hashes = ti->info_hashes();
  std::string const infohash = info_hash_hex(info_hashes);

  // Duplicate detection: if the session already serves this torrent, report it
  // as present rather than relying on libtorrent's duplicate behavior (it
  // throws unless duplicate_is_error is cleared). Compare on the same
  // best-available hash used elsewhere so v2-only torrents are covered too;
  // find_torrent() only accepts a v1 SHA-1 hash.
  for (lt::torrent_handle const& h : impl_->session.get_torrents()) {
    if (h.is_valid() && info_hash_hex(h.info_hashes()) == infohash) {
      return rust::String("present\t" + infohash + "\t" + h.status().name);
    }
  }

  lt::add_torrent_params atp;
  atp.ti = ti;
  atp.save_path = std::string(save_path);
  atp.storage_mode = lt::storage_mode_sparse;
  atp.flags |= lt::torrent_flags::upload_mode;
  atp.flags &= ~lt::torrent_flags::auto_managed;
  // Belt and suspenders: if a torrent raced in, return the existing handle
  // instead of throwing on duplicate.
  atp.flags &= ~lt::torrent_flags::duplicate_is_error;

  lt::torrent_handle handle = impl_->session.add_torrent(atp);

  // upload_mode is what keeps this torrent from downloading any payload; it is
  // sufficient on its own. Do NOT also zero every piece priority: doing so
  // makes libtorrent consider the torrent to have nothing left to want, and it
  // then announces to trackers with `event=paused`. Real trackers drop paused
  // peers, so downloaders would never discover us and metadata would never be
  // served. (Announcing as a live peer is the whole point of this tool.)

  // Clearing auto_managed leaves the torrent paused; resume it explicitly.
  handle.resume();

  impl_->has_torrent = true;
  return rust::String("added\t" + infohash + "\t" + ti->name());
}

bool Session::remove_torrent(rust::Str infohash_hex) {
  std::string const target(infohash_hex);
  if (target.size() != 40) {
    return false;
  }
  // match on the same best-available hash used when adding, so v2-only
  // torrents are handled too (find_torrent only accepts a v1 SHA-1 hash).
  for (lt::torrent_handle const& h : impl_->session.get_torrents()) {
    if (!h.is_valid()) {
      continue;
    }
    if (info_hash_hex(h.info_hashes()) == target) {
      // No delete_files: torrent-fish never stores payload, and removing the
      // handle should never touch user data.
      impl_->session.remove_torrent(h);
      return true;
    }
  }
  return false;
}

rust::Vec<rust::String> Session::infohashes() const {
  rust::Vec<rust::String> out;
  for (lt::torrent_handle const& h : impl_->session.get_torrents()) {
    if (h.is_valid()) {
      out.push_back(rust::String(info_hash_hex(h.info_hashes())));
    }
  }
  return out;
}

static std::string torrent_name(lt::torrent_handle const& h) {
  if (h.is_valid()) {
    if (auto ti = h.torrent_file()) {
      return ti->name();
    }
  }
  return "?";
}

rust::Vec<rust::String> Session::pop_alerts() const {
  rust::Vec<rust::String> out;
  std::vector<lt::alert*> alerts;
  impl_->session.pop_alerts(&alerts);

  const int level = impl_->log_level;
  for (lt::alert* a : alerts) {
    switch (a->type()) {
      // The only event that means "a client pulled metadata from us" is the
      // outgoing UT_METADATA data message (peer_log). Metadata is sent as
      // several pieces, so collapse a burst to one line per (torrent, peer);
      // a different client is reported again. Verbose+ only.
      case lt::peer_log_alert::alert_type: {
        if (level < 1) break;
        auto* p = lt::alert_cast<lt::peer_log_alert>(a);
        if (p->event_type && std::string(p->event_type) == "UT_METADATA" &&
            p->direction == lt::peer_log_alert::outgoing_message) {
          std::string const name = torrent_name(p->handle);
          std::string const ih = p->handle.is_valid()
                                     ? info_hash_hex(p->handle.info_hashes())
                                     : std::string("?");
          // Bound memory: this set only exists to collapse a metadata burst to
          // one line. If it gets large (very many distinct clients), clear it;
          // the only cost is a possible duplicate line for a very old peer.
          if (impl_->served_peers.size() > 100000) {
            impl_->served_peers.clear();
          }
          if (impl_->served_peers.insert(served_key(ih, p->endpoint)).second) {
            std::ostringstream os;
            os << "[torrent-fish] A client downloaded metadata for \"" << name
               << "\" (" << p->endpoint << ")";
            out.push_back(rust::String(os.str()));
          }
        }
        break;
      }
      // Incoming peer connections (debug). Tells you whether a client even
      // reached us, which is the first thing to check for reachability issues.
      case lt::incoming_connection_alert::alert_type: {
        if (level < 2) break;
        auto* c = lt::alert_cast<lt::incoming_connection_alert>(a);
        std::ostringstream os;
        os << "[torrent-fish] Incoming connection from " << c->endpoint;
        out.push_back(rust::String(os.str()));
        break;
      }
      // Everything else: libtorrent errors are always surfaced (they are rare
      // and important — listen/file/metadata failures); other alerts are debug.
      default: {
        bool const is_error = (a->category() & lt::alert_category::error) != 0;
        if (is_error || level >= 2) {
          out.push_back(rust::String(a->message()));
        }
        break;
      }
    }
  }
  return out;
}

std::uint16_t Session::listen_port() const { return impl_->session.listen_port(); }

// Return a snapshot of the first torrent's status, or a defaults value if none.
// Returning by value (rather than a pointer into a reused static buffer) avoids
// a dangling-pointer footgun: a later call cannot invalidate an earlier result.
static lt::torrent_status first_status(const lt::session& s) {
  auto handles = s.get_torrents();
  if (handles.empty()) {
    return lt::torrent_status{};
  }
  return handles.front().status();
}

bool Session::upload_mode() const {
  return bool(first_status(impl_->session).flags & lt::torrent_flags::upload_mode);
}
bool Session::auto_managed() const {
  return bool(first_status(impl_->session).flags & lt::torrent_flags::auto_managed);
}
bool Session::paused() const {
  return bool(first_status(impl_->session).flags & lt::torrent_flags::paused);
}
bool Session::has_metadata() const { return first_status(impl_->session).has_metadata; }
std::int64_t Session::total_wanted() const {
  return first_status(impl_->session).total_wanted;
}
std::int64_t Session::total_download() const {
  return first_status(impl_->session).total_download;
}
std::int64_t Session::total_payload_download() const {
  return first_status(impl_->session).total_payload_download;
}
std::int64_t Session::total_upload() const {
  return first_status(impl_->session).total_upload;
}
std::uint32_t Session::num_pieces() const {
  return static_cast<std::uint32_t>(first_status(impl_->session).num_pieces);
}

std::unique_ptr<Session> new_session(
    rust::Str user_agent, rust::Str listen_interfaces,
    std::int64_t download_rate_limit, std::int64_t upload_rate_limit,
    std::int64_t connections_limit, rust::Str outgoing_interfaces, bool has_proxy,
    rust::Str proxy_hostname, std::uint16_t proxy_port, int log_level) {
  return std::make_unique<Session>(user_agent, listen_interfaces,
                                   download_rate_limit, upload_rate_limit,
                                   connections_limit, outgoing_interfaces,
                                   has_proxy, proxy_hostname, proxy_port,
                                   log_level);
}

rust::String libtorrent_version() { return rust::String(lt::version()); }

rust::String probe_metadata(rust::Str torrent_path, std::uint16_t peer_port,
                            std::int64_t timeout_ms) {
  auto ti = std::make_shared<lt::torrent_info>(std::string(torrent_path));

  lt::settings_pack sp;
  sp.set_str(lt::settings_pack::listen_interfaces, "127.0.0.1:0");
  sp.set_bool(lt::settings_pack::enable_dht, false);
  sp.set_bool(lt::settings_pack::enable_lsd, false);
  sp.set_bool(lt::settings_pack::enable_upnp, false);
  sp.set_bool(lt::settings_pack::enable_natpmp, false);
  lt::session session(sp);

  lt::add_torrent_params atp;
  atp.info_hashes = ti->info_hashes();
  atp.save_path = "/tmp/tf-probe-dl";
  atp.peers.emplace_back(lt::make_address("127.0.0.1"), peer_port);
  atp.flags |= lt::torrent_flags::upload_mode;  // we only want metadata
  lt::torrent_handle h = session.add_torrent(atp);

  const auto deadline =
      std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout_ms);
  while (std::chrono::steady_clock::now() < deadline) {
    if (h.status().has_metadata) {
      auto tf = h.torrent_file();
      return rust::String(tf ? tf->name() : std::string());
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(100));
  }
  throw std::runtime_error("metadata not received from peer within timeout");
}

}  // namespace torrentfish
