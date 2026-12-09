// torrent-fish: a metadata-only BitTorrent peer.
//
// Rust port of torrent-fish.py. The libtorrent interactions live in a small CXX
// bridge (`shim/torrent_fish_shim.cpp`); all policy (CLI parsing, file
// discovery, port/rate conversion, proxy parsing, skip-on-error) is in `cli` so
// it can be unit-tested without a live session.

use std::collections::HashSet;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

mod bridge;
mod cli;
mod rss;

use bridge::ffi;
use cli::{Options, ParseResult};

/// Recursively collect every regular file under `directory`, absolute. Mirrors
/// Python's `os.walk`-based helper (does not follow directory symlinks).
fn find_files(directory: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(base) = std::fs::canonicalize(directory) {
        walk(&base, &mut out);
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Mirror os.walk(followlinks=False): do not recurse into symlinked
        // directories, but do include symlinked files (and anything that
        // resolves to a regular file).
        match entry.file_type() {
            Ok(ft) if ft.is_dir() => walk(&path, out),
            Ok(ft) if ft.is_file() => out.push(path.to_string_lossy().into_owned()),
            Ok(ft) if ft.is_symlink() && path.is_file() => {
                out.push(path.to_string_lossy().into_owned());
            }
            _ => {}
        }
    }
}

/// Wrap a bare IPv6 literal in brackets so `host:port` parsing works. A value
/// with two or more `:` that isn't already bracketed is a bare IPv6 address
/// (IPv4, hostnames, and `host:port` have at most one colon). Already-bracketed
/// values are returned as-is.
fn bracket_ipv6(s: &str) -> String {
    if s.starts_with('[') {
        s.to_string()
    } else if s.matches(':').count() >= 2 {
        format!("[{s}]")
    } else {
        s.to_string()
    }
}

/// Build libtorrent's `listen_interfaces` setting from a comma-separated list of
/// interfaces/addresses and the port.
///
/// Each element gets `:PORT` appended (bare IPv6 literals are bracketed first,
/// so `::` becomes `[::]:PORT`) unless it already ends with `:PORT`. A natural
/// list like `"0.0.0.0,[::]"` becomes `"0.0.0.0:6881,[::]:6881"`, the form
/// libtorrent wants for listening on several sockets at once.
///
/// An empty or all-blank input falls back to the dual-stack default rather than
/// producing an empty setting (which would leave no listening sockets).
fn build_listen_interfaces(interface: &str, port: u16) -> String {
    let built = build_listen_interfaces_raw(interface, port);
    if built.is_empty() {
        build_listen_interfaces_raw(crate::cli::DEFAULT_LISTEN_INTERFACE, port)
    } else {
        built
    }
}

fn build_listen_interfaces_raw(interface: &str, port: u16) -> String {
    let suffix = format!(":{port}");
    interface
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            // Bracket a bare IPv6 literal first, then append the port unless the
            // (now bracketed) form already carries it (e.g. `[::]:6881`).
            let host = bracket_ipv6(s);
            if host.ends_with(&suffix) {
                host
            } else {
                format!("{host}{suffix}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Build the libtorrent session from normalized CLI options.
fn new_session(opts: &Options) -> cxx::UniquePtr<ffi::Session> {
    let user_agent = format!(
        "libtorrent/{} (https://torrent.fish/)",
        ffi::libtorrent_version()
    );
    let listen_interfaces = build_listen_interfaces(&opts.listen_interface, opts.port);
    let (has_proxy, proxy_hostname, proxy_port) = match &opts.proxy {
        Some(p) => (true, p.host.as_str(), p.port),
        None => (false, "", 0),
    };
    ffi::new_session(
        &user_agent,
        &listen_interfaces,
        opts.max_download_rate,
        opts.max_upload_rate,
        opts.connections_limit,
        &opts.outgoing_interface,
        has_proxy,
        proxy_hostname,
        proxy_port,
        opts.log_level,
    )
}

fn main() -> ExitCode {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();

    // Hidden test/probe helper: fetch metadata for a torrent from a torrent-fish
    // peer, proving metadata serving without any external torrent client.
    // Usage: torrent-fish --probe-metadata <torrent> <port> [timeout_ms]
    if args
        .first()
        .map(|a| a == "--probe-metadata")
        .unwrap_or(false)
    {
        args.remove(0);
        let torrent = args.first().map(|a| a.to_string_lossy().into_owned());
        let port = args
            .get(1)
            .and_then(|p| p.to_str())
            .and_then(|p| p.parse().ok());
        let timeout = args
            .get(2)
            .and_then(|t| t.to_str())
            .and_then(|t| t.parse().ok())
            .unwrap_or(20_000);
        let (Some(torrent), Some(port)) = (torrent, port) else {
            eprintln!("usage: torrent-fish --probe-metadata <torrent> <port> [timeout_ms]");
            return ExitCode::from(2);
        };
        return match ffi::probe_metadata(&torrent, port, timeout) {
            Ok(name) => {
                println!("PROBE_OK {name}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("PROBE_FAILED {err}");
                ExitCode::from(1)
            }
        };
    }

    let opts = match cli::parse(std::env::args_os().skip(1)) {
        Ok(ParseResult::Run(opts)) => opts,
        Ok(ParseResult::Help(text)) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    run(opts)
}

fn run(opts: Options) -> ExitCode {
    let mut session = new_session(&opts);

    // --- Local torrents: loaded once, always served, never removed. ---
    // Scan --load-path only when it was given explicitly, or when no feeds are
    // configured (preserving the container's default /opt behavior). With
    // --rss only, we don't touch the default /opt mount.
    let scan_local = opts.load_path_explicit || opts.rss_urls.is_empty();
    let torrent_files = if scan_local {
        find_files(&opts.load_path)
    } else {
        Vec::new()
    };
    let mut local_hashes: HashSet<String> = HashSet::new();
    let mut local_loaded = 0usize;
    for torrent_file in &torrent_files {
        let bytes = match std::fs::read(torrent_file) {
            Ok(b) => b,
            Err(err) => {
                println!("[torrent-fish] Skipping {torrent_file}: {err}");
                continue;
            }
        };
        match add_torrent_bytes(&mut session, &bytes, &opts.save_path) {
            Ok((_, infohash, name)) => {
                println!("[torrent-fish] Serving local torrent \"{name}\" ({infohash})");
                local_hashes.insert(infohash);
                local_loaded += 1;
            }
            Err(err) => println!("[torrent-fish] Skipping {torrent_file}: {err}"),
        }
    }

    if local_loaded == 0 && opts.rss_urls.is_empty() {
        if torrent_files.is_empty() {
            println!("[torrent-fish] No files found and no --rss feeds given. Quitting ...");
        } else {
            println!(
                "[torrent-fish] No valid torrents found and no --rss feeds given. Quitting ..."
            );
        }
        return ExitCode::from(1);
    }

    let mut store = rss::FeedStore::new(&opts.rss_urls);
    let timeout = Duration::from_secs(opts.rss_timeout.max(1));

    // First refresh happens immediately so feeds are served at startup.
    refresh_all(&mut session, &opts, &mut store, &local_hashes, timeout);

    // Test/diagnostic mode: after a soak period, print accounting and exit so
    // integration tests can assert that metadata is served while no torrent
    // data is downloaded. Never enabled in normal operation.
    if std::env::var("TF_METRICS").is_ok() {
        metrics_and_exit(&mut session);
        return ExitCode::SUCCESS;
    }

    // Steady state: drain alerts and refresh feeds on the configured interval.
    let interval = opts.refresh_interval;
    let mut since_refresh = Duration::ZERO;
    let tick = Duration::from_millis(100);
    loop {
        print_alerts(&session);
        if interval > 0 && !opts.rss_urls.is_empty() {
            since_refresh += tick;
            if since_refresh >= Duration::from_secs(interval) {
                since_refresh = Duration::ZERO;
                refresh_all(&mut session, &opts, &mut store, &local_hashes, timeout);
            }
        }
        std::thread::sleep(tick);
    }
}

/// Print pending libtorrent/peer events. The shim returns user-facing events
/// already tagged with "[torrent-fish]"; raw libtorrent messages (only emitted
/// at debug level) are prefixed with "[libtorrent]".
fn print_alerts(session: &cxx::UniquePtr<ffi::Session>) {
    for message in session.pop_alerts() {
        if message.starts_with("[torrent-fish]") {
            println!("{message}");
        } else {
            println!("[libtorrent] {message}");
        }
    }
}

/// Add already-loaded bencoded torrent bytes. Returns (added?, infohash, name).
fn add_torrent_bytes(
    session: &mut cxx::UniquePtr<ffi::Session>,
    bytes: &[u8],
    save_path: &str,
) -> Result<(bool, String, String), String> {
    let status = session
        .pin_mut()
        .add_torrent(bytes, save_path)
        .map_err(|e| e.to_string())?;
    let mut parts = status.splitn(3, '\t');
    let kind = parts.next().unwrap_or("");
    let infohash = parts.next().unwrap_or("").to_string();
    let name = parts.next().unwrap_or("").to_string();
    Ok((kind == "added", infohash, name))
}

/// Fetch every feed once and reconcile the session: add newly advertised
/// torrents, keep ones whose refresh failed, and drop ones no feed wants.
fn refresh_all(
    session: &mut cxx::UniquePtr<ffi::Session>,
    opts: &Options,
    store: &mut rss::FeedStore,
    local_hashes: &HashSet<String>,
    timeout: Duration,
) {
    for feed_url in store.feed_urls() {
        refresh_feed(session, opts, store, &feed_url, timeout);
    }
    // Remove torrents that no feed advertises anymore (local ones stay).
    let desired = store.desired();
    let served: Vec<String> = session.infohashes().into_iter().collect();
    for infohash in remove_candidates(&served, &desired, local_hashes) {
        if session.pin_mut().remove_torrent(&infohash) {
            println!("[torrent-fish] Removed torrent {infohash} (no longer in any feed)");
        }
    }
}

fn refresh_feed(
    session: &mut cxx::UniquePtr<ffi::Session>,
    opts: &Options,
    store: &mut rss::FeedStore,
    feed_url: &str,
    timeout: Duration,
) {
    let items = match rss::load_feed(
        feed_url,
        timeout,
        opts.proxy_url().as_deref(),
        opts.rss_allow_private,
        opts.rss_limits(),
    ) {
        Ok(items) => items,
        Err(err) => {
            println!(
                "[torrent-fish] Feed {feed_url} refresh failed ({err}); keeping existing torrents"
            );
            return;
        }
    };

    let old = store.known(feed_url);
    let served: HashSet<String> = session.infohashes().into_iter().collect();
    let mut known: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();
    let mut added = 0usize;
    let mut failed = 0usize;

    for item in &items {
        // Skip re-downloading a torrent we already serve for this feed.
        if let Some((infohash, _)) = old.get(&item.torrent_url) {
            if served.contains(infohash) {
                known.insert(item.torrent_url.clone(), old[&item.torrent_url].clone());
                continue;
            }
        }
        let bytes = match rss::fetch(
            &item.torrent_url,
            timeout,
            opts.proxy_url().as_deref(),
            opts.rss_max_torrent_bytes,
            opts.rss_allow_private,
        ) {
            Ok(b) => b,
            Err(err) => {
                println!(
                    "[torrent-fish] Feed {feed_url}: could not fetch \"{}\" ({err})",
                    item.title
                );
                // Preserve a previously-served torrent through transient errors.
                if let Some(prev) = old.get(&item.torrent_url) {
                    known.insert(item.torrent_url.clone(), prev.clone());
                }
                failed += 1;
                continue;
            }
        };
        match add_torrent_bytes(session, &bytes, &opts.save_path) {
            Ok((is_new, infohash, _name)) => {
                if is_new {
                    println!(
                        "[torrent-fish] Added \"{}\" ({infohash}) from {feed_url}",
                        item.title
                    );
                    added += 1;
                }
                known.insert(item.torrent_url.clone(), (infohash, item.title.clone()));
            }
            Err(err) => {
                println!(
                    "[torrent-fish] Feed {feed_url}: invalid torrent for \"{}\" ({err})",
                    item.title
                );
                if let Some(prev) = old.get(&item.torrent_url) {
                    known.insert(item.torrent_url.clone(), prev.clone());
                }
                failed += 1;
            }
        }
    }

    store.replace(feed_url, known);
    if added > 0 || failed > 0 {
        println!(
            "[torrent-fish] Feed {feed_url}: {} torrent(s) advertised, {added} added, {failed} failed",
            items.len()
        );
    }
}

/// Torrents to remove: served but neither desired by any feed nor local.
fn remove_candidates(
    served: &[String],
    desired: &std::collections::BTreeSet<String>,
    local: &HashSet<String>,
) -> Vec<String> {
    served
        .iter()
        .filter(|h| !desired.contains(*h) && !local.contains(*h))
        .cloned()
        .collect()
}

fn metrics_and_exit(session: &mut cxx::UniquePtr<ffi::Session>) {
    let secs: u64 = std::env::var("TF_METRICS_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    std::thread::sleep(Duration::from_secs(secs));
    print_alerts(session);
    println!("METRIC serve={}", session.listen_port());
    println!("METRIC has_metadata={}", u8::from(session.has_metadata()));
    println!("METRIC upload_mode={}", u8::from(session.upload_mode()));
    println!("METRIC auto_managed={}", u8::from(session.auto_managed()));
    println!("METRIC paused={}", u8::from(session.paused()));
    println!("METRIC total_wanted={}", session.total_wanted());
    println!("METRIC total_download={}", session.total_download());
    println!(
        "METRIC total_payload_download={}",
        session.total_payload_download()
    );
    println!("METRIC total_upload={}", session.total_upload());
    println!("METRIC num_pieces={}", session.num_pieces());
    println!("METRICS_END");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_interfaces_single_and_dual() {
        assert_eq!(build_listen_interfaces("0.0.0.0", 6881), "0.0.0.0:6881");
        assert_eq!(build_listen_interfaces("[::]", 6881), "[::]:6881");
        assert_eq!(
            build_listen_interfaces("0.0.0.0,[::]", 6881),
            "0.0.0.0:6881,[::]:6881"
        );
        // Whitespace tolerated; empty elements dropped.
        assert_eq!(
            build_listen_interfaces(" 0.0.0.0 , [::] ", 6881),
            "0.0.0.0:6881,[::]:6881"
        );
        // An element that already carries the port is not doubled.
        assert_eq!(
            build_listen_interfaces("0.0.0.0:6881,[::]", 6881),
            "0.0.0.0:6881,[::]:6881"
        );
    }

    #[test]
    fn listen_interfaces_bracket_bare_ipv6_and_fallback() {
        // Bare IPv6 literals are bracketed so host:port parsing works.
        assert_eq!(build_listen_interfaces("::", 6881), "[::]:6881");
        assert_eq!(
            build_listen_interfaces("2001:db8::1", 6881),
            "[2001:db8::1]:6881"
        );
        assert_eq!(
            build_listen_interfaces("0.0.0.0,2001:db8::1", 6881),
            "0.0.0.0:6881,[2001:db8::1]:6881"
        );
        // Empty/all-blank falls back to the dual-stack default (never empty).
        let default = build_listen_interfaces(crate::cli::DEFAULT_LISTEN_INTERFACE, 6881);
        assert_eq!(build_listen_interfaces("", 6881), default);
        assert_eq!(build_listen_interfaces(" ,  ", 6881), default);
        assert!(!build_listen_interfaces("", 6881).is_empty());
    }

    #[test]
    fn finds_files_recursively_and_absolutely() {
        let dir = tempdir();
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("top.torrent"), b"x").unwrap();
        std::fs::write(dir.join("a/b/deep.torrent"), b"y").unwrap();

        let found = find_files(dir.to_str().unwrap());
        let mut names: Vec<_> = found
            .iter()
            .map(|p| {
                Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        names.sort();
        assert_eq!(names, vec!["deep.torrent", "top.torrent"]);
        assert!(found.iter().all(|p| Path::new(p).is_absolute()));
    }

    #[test]
    fn missing_directory_is_empty() {
        assert!(find_files("/definitely/does/not/exist/xyz").is_empty());
    }

    #[test]
    fn removal_keeps_local_and_desired() {
        use std::collections::BTreeSet;
        let served = vec![
            "feed_a".to_string(),
            "local_b".to_string(),
            "gone".to_string(),
        ];
        let desired = BTreeSet::from(["feed_a".to_string()]);
        let local = HashSet::from(["local_b".to_string()]);
        let remove = remove_candidates(&served, &desired, &local);
        assert_eq!(remove, vec!["gone".to_string()]);
    }

    fn tempdir() -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "torrent-fish-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}
