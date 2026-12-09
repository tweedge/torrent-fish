// CLI parsing and option normalization, mirroring torrent-fish.py's optparse
// behavior: same flags, defaults, conversions, and validation.

use std::ffi::OsString;

pub const DEFAULT_PORT: u16 = 6881;
/// Default listen interfaces: both IPv4 and IPv6 (dual-stack) for broad peer
/// compatibility. An explicit "0.0.0.0" or "::" selects a single family.
pub const DEFAULT_LISTEN_INTERFACE: &str = "0.0.0.0,[::]";
pub const DEFAULT_PROXY_PORT: u16 = 8080;
/// Default RSS refresh interval in seconds (1 hour). 0 disables periodic refresh
/// (the feed is fetched once at startup).
pub const DEFAULT_REFRESH_INTERVAL: u64 = 3600;
/// Default per-request HTTP timeout for feeds and torrents in seconds.
pub const DEFAULT_RSS_TIMEOUT: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub port: u16,
    pub listen_interface: String,
    pub outgoing_interface: String,
    pub max_download_rate: i64,
    pub max_upload_rate: i64,
    pub connections_limit: i64,
    pub load_path: String,
    /// True if the user passed --load-path (vs. the /opt default).
    pub load_path_explicit: bool,
    pub save_path: String,
    pub proxy: Option<Proxy>,
    /// RSS feed URLs, in the order given (may be empty).
    pub rss_urls: Vec<String>,
    /// Seconds between feed refreshes; 0 means fetch once at startup only.
    pub refresh_interval: u64,
    /// Per-request HTTP timeout, seconds.
    pub rss_timeout: u64,
    /// Allow feeds/torrents to resolve to loopback/private/internal addresses.
    /// Off by default so untrusted feed contents cannot be used to reach
    /// internal services (SSRF). Intended for tests and trusted local mirrors.
    pub rss_allow_private: bool,
    /// Max bytes read from a feed document (defensive cap).
    pub rss_max_feed_bytes: u64,
    /// Max bytes read from a single downloaded `.torrent`.
    pub rss_max_torrent_bytes: u64,
    /// Max torrent items acted on from a single feed.
    pub rss_max_items: usize,
    /// Log verbosity handed to libtorrent: 0 = quiet (default), 1 = verbose
    /// (log each client that downloads metadata), 2 = debug (also log client
    /// connections and other libtorrent events useful for network triage).
    pub log_level: i32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            port: DEFAULT_PORT,
            listen_interface: DEFAULT_LISTEN_INTERFACE.to_string(),
            outgoing_interface: String::new(),
            max_download_rate: -1,
            max_upload_rate: -1,
            connections_limit: 800,
            load_path: "/opt".to_string(),
            load_path_explicit: false,
            save_path: "/opt".to_string(),
            proxy: None,
            rss_urls: Vec::new(),
            refresh_interval: DEFAULT_REFRESH_INTERVAL,
            rss_timeout: DEFAULT_RSS_TIMEOUT,
            rss_allow_private: false,
            rss_max_feed_bytes: crate::rss::DEFAULT_MAX_FEED_BODY,
            rss_max_torrent_bytes: crate::rss::DEFAULT_MAX_TORRENT_BODY,
            rss_max_items: crate::rss::DEFAULT_MAX_ITEMS_PER_FEED,
            log_level: 0,
        }
    }
}

impl Options {
    /// HTTP proxy as a `host:port` string for the RSS/HTTP client, if set.
    pub fn proxy_url(&self) -> Option<String> {
        self.proxy
            .as_ref()
            .map(|p| format!("{}:{}", p.host, p.port))
    }

    /// Feed-fetch limits derived from the configured caps.
    pub fn rss_limits(&self) -> crate::rss::Limits {
        crate::rss::Limits {
            max_feed_bytes: self.rss_max_feed_bytes,
            max_torrent_bytes: self.rss_max_torrent_bytes,
            max_items: self.rss_max_items,
        }
    }
}

pub enum ParseResult {
    Run(Options),
    Help(String),
}

/// Convert a raw port into a usable TCP port, falling back to the default when
/// out of range (matches the Python `sanitize_port`).
pub fn sanitize_port(port: i64) -> u16 {
    if (1..=65535).contains(&port) {
        port as u16
    } else {
        DEFAULT_PORT
    }
}

/// True if `s` is an optionally-signed run of ASCII digits. Used to distinguish
/// a numeric value that is merely too large for i128 (Python's arbitrary
/// precision `int()` accepts any length) from genuine non-numeric input.
fn is_integer_literal(s: &str) -> bool {
    let d = s.strip_prefix(['+', '-']).unwrap_or(s);
    !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())
}

/// Parse a port, mapping any out-of-range (including overflow) value to the
/// default, mirroring Python's arbitrary-precision `int()` + `sanitize_port`.
fn parse_port(v: &str) -> Result<u16, String> {
    match v.parse::<i64>() {
        Ok(n) => Ok(sanitize_port(n)),
        Err(_) if is_integer_literal(v) => {
            // Parse as i128 to handle slightly-larger values precisely, then
            // fall back to the default for anything that still overflows.
            match v.parse::<i128>() {
                Ok(n) => Ok(sanitize_port(
                    n.clamp(i64::MIN as i128, i64::MAX as i128) as i64
                )),
                Err(_) => Ok(DEFAULT_PORT),
            }
        }
        Err(_) => Err(format!("invalid port: {v}")),
    }
}

/// Parse an integer, saturating values too large for i64 (Python's `int()` has
/// no such limit) instead of erroring.
fn parse_i64_lenient(v: &str) -> Result<i64, String> {
    if let Ok(n) = v.parse::<i64>() {
        return Ok(n);
    }
    if let Ok(n) = v.parse::<i128>() {
        return Ok(n.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
    }
    if is_integer_literal(v) {
        return Ok(if v.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        });
    }
    Err(format!("invalid number: {v}"))
}

/// Parse an unsigned integer, saturating values too large for u64 instead of
/// erroring.
fn parse_u64_lenient(v: &str) -> Result<u64, String> {
    if let Ok(n) = v.parse::<u64>() {
        return Ok(n);
    }
    if v.starts_with('-') {
        return Err(format!("invalid number: {v}"));
    }
    if v.bytes().all(|b| b.is_ascii_digit()) && !v.is_empty() {
        return Ok(u64::MAX);
    }
    Err(format!("invalid number: {v}"))
}

/// Convert a rate in kB/s to libtorrent's bytes/s limit (-1 means infinite).
pub fn convert_rate_limit(rate_kbps: f64) -> i64 {
    let rate = (rate_kbps * 1000.0) as i64;
    if rate > 0 {
        rate
    } else {
        -1
    }
}

/// Parse `host[:port]` into a proxy, tolerating missing/invalid ports by
/// falling back to the default (matches the hardened Python behavior).
pub fn parse_proxy_host(value: &str) -> Option<Proxy> {
    if value.is_empty() {
        return None;
    }
    let (host, port) = match value.split_once(':') {
        Some((h, p)) => (h, p.parse::<i64>().unwrap_or(i64::from(DEFAULT_PROXY_PORT))),
        None => (value, i64::from(DEFAULT_PROXY_PORT)),
    };
    let port = if (1..=65535).contains(&port) {
        port as u16
    } else {
        DEFAULT_PROXY_PORT
    };
    Some(Proxy {
        host: host.to_string(),
        port,
    })
}

fn help_text() -> String {
    "\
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
                            Interface(s) for incoming connections, comma
                            separated. Default: 0.0.0.0,[::] (all IPv4 + IPv6,
                            for broad compatibility). Use 0.0.0.0 for IPv4 only
                            or :: for IPv6 only.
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

LOGGING (default: quiet — no per-client logs):
  -v, --verbose             Log each client that downloads torrent metadata.
  --debug                   Also log client connections and other libtorrent
                            events useful for debugging networking. Very noisy;
                            do not leave on.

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
  torrent-fish -l /srv/torrents \\
    --rss https://example.com/a.xml --rss https://example.com/b.xml
"
    .to_string()
}

/// Parse CLI args. Mirrors Python's `optparse` behavior:
/// - `--flag value`, `--flag=value`, `-f value`, and glued `-fvalue`
/// - non-option (positional) arguments are collected and ignored
/// - `--` stops option parsing (the rest is positional/ignored)
pub fn parse<I>(args: I) -> Result<ParseResult, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut opts = Options::default();
    let mut args = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .peekable();
    let mut only_positional = false;

    while let Some(arg) = args.next() {
        if only_positional {
            continue; // positional token: ignored, like optparse
        }
        if arg == "--" {
            only_positional = true;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" {
            continue; // positional argument: ignored, like optparse
        }

        // Only long options use `--flag=value`; split on `=` for those. For
        // short options everything after the flag char is the (glued) value, so
        // `-l/path=x` keeps `=x` rather than being split before glue handling.
        let (flag, inline) = if let Some(rest) = arg.strip_prefix("--") {
            match rest.split_once('=') {
                Some((f, v)) => (format!("--{f}"), Some(v.to_string())),
                None => (arg.clone(), None),
            }
        } else {
            (arg.clone(), None)
        };

        let mut take = |name: &str| -> Result<String, String> {
            if let Some(v) = inline.clone() {
                Ok(v)
            } else {
                args.next()
                    .ok_or_else(|| format!("option {name} requires an argument"))
            }
        };

        match flag.as_str() {
            "-h" | "--help" => return Ok(ParseResult::Help(help_text())),
            "-p" | "--port" => {
                let v = take("--port")?;
                opts.port = parse_port(&v)?;
            }
            "-i" | "--listen-interface" => opts.listen_interface = take("--listen-interface")?,
            "-o" | "--outgoing-interface" => {
                opts.outgoing_interface = take("--outgoing-interface")?
            }
            "-d" | "--max-download-rate" => {
                let v = take("--max-download-rate")?;
                let n: f64 = v.parse().map_err(|_| format!("invalid rate: {v}"))?;
                opts.max_download_rate = convert_rate_limit(n);
            }
            "-u" | "--max-upload-rate" => {
                let v = take("--max-upload-rate")?;
                let n: f64 = v.parse().map_err(|_| format!("invalid rate: {v}"))?;
                opts.max_upload_rate = convert_rate_limit(n);
            }
            "-c" | "--connections_limit" | "--connections-limit" => {
                let v = take("--connections_limit")?;
                opts.connections_limit = parse_i64_lenient(&v)?;
            }
            "-l" | "--load-path" => {
                opts.load_path = take("--load-path")?;
                opts.load_path_explicit = true;
            }
            "-s" | "--save-path" => opts.save_path = take("--save-path")?,
            "-f" | "--rss" => opts.rss_urls.push(take("--rss")?),
            "--rss-refresh" => {
                let v = take("--rss-refresh")?;
                opts.refresh_interval = parse_u64_lenient(&v)?;
            }
            "--rss-timeout" => {
                let v = take("--rss-timeout")?;
                opts.rss_timeout = parse_u64_lenient(&v)?;
            }
            "--rss-allow-private" => opts.rss_allow_private = true,
            "--rss-max-feed-bytes" => {
                let v = take("--rss-max-feed-bytes")?;
                opts.rss_max_feed_bytes = parse_u64_lenient(&v)?;
            }
            "--rss-max-torrent-bytes" => {
                let v = take("--rss-max-torrent-bytes")?;
                opts.rss_max_torrent_bytes = parse_u64_lenient(&v)?;
            }
            "--rss-max-items" => {
                let v = take("--rss-max-items")?;
                opts.rss_max_items = usize::try_from(parse_u64_lenient(&v)?).unwrap_or(usize::MAX);
            }
            "-r" | "--proxy-host" => {
                let v = take("--proxy-host")?;
                opts.proxy = parse_proxy_host(&v);
            }
            "-v" | "--verbose" => opts.log_level = opts.log_level.max(1),
            "--debug" => opts.log_level = 2,
            other if is_glued_short(other) => {
                // A short option with an attached value, e.g. `-p6881`.
                let (short, value) = other.split_at(2);
                apply_short(&mut opts, short, value.to_string())?;
            }
            other => return Err(format!("no such option: {other}")),
        }
    }

    Ok(ParseResult::Run(opts))
}

/// `-Xvalue` where X is a known value-taking short option.
fn is_glued_short(arg: &str) -> bool {
    let bytes = arg.as_bytes();
    bytes.len() > 2
        && bytes[0] == b'-'
        && bytes[1] != b'-'
        && matches!(
            bytes[1],
            b'p' | b'i' | b'o' | b'd' | b'u' | b'c' | b'l' | b's' | b'r' | b'f'
        )
}

/// Apply a value-taking short option whose value was glued to the flag.
fn apply_short(opts: &mut Options, short: &str, value: String) -> Result<(), String> {
    match short {
        "-p" => opts.port = parse_port(&value)?,
        "-i" => opts.listen_interface = value,
        "-o" => opts.outgoing_interface = value,
        "-d" => {
            let n: f64 = value
                .parse()
                .map_err(|_| format!("invalid rate: {value}"))?;
            opts.max_download_rate = convert_rate_limit(n);
        }
        "-u" => {
            let n: f64 = value
                .parse()
                .map_err(|_| format!("invalid rate: {value}"))?;
            opts.max_upload_rate = convert_rate_limit(n);
        }
        "-c" => opts.connections_limit = parse_i64_lenient(&value)?,
        "-l" => {
            opts.load_path = value;
            opts.load_path_explicit = true;
        }
        "-s" => opts.save_path = value,
        "-f" => opts.rss_urls.push(value),
        "-r" => opts.proxy = parse_proxy_host(&value),
        _ => return Err(format!("no such option: {short}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn run(items: &[&str]) -> Options {
        match parse(args(items)).unwrap() {
            ParseResult::Run(o) => o,
            ParseResult::Help(_) => panic!("unexpected help"),
        }
    }

    #[test]
    fn defaults_match_python() {
        let o = run(&[]);
        assert_eq!(o.port, 6881);
        assert_eq!(o.listen_interface, "0.0.0.0,[::]");
        assert_eq!(o.outgoing_interface, "");
        assert_eq!(o.max_download_rate, -1);
        assert_eq!(o.max_upload_rate, -1);
        assert_eq!(o.connections_limit, 800);
        assert_eq!(o.load_path, "/opt");
        assert!(!o.load_path_explicit);
        assert_eq!(o.save_path, "/opt");
        assert_eq!(o.proxy, None);
        assert!(o.rss_urls.is_empty());
        assert_eq!(o.refresh_interval, DEFAULT_REFRESH_INTERVAL);
        assert_eq!(o.rss_timeout, DEFAULT_RSS_TIMEOUT);
        assert!(!o.rss_allow_private);
    }

    #[test]
    fn rss_allow_private_flag() {
        assert!(run(&["--rss-allow-private"]).rss_allow_private);
        assert!(!run(&[]).rss_allow_private);
    }

    #[test]
    fn log_level_default_and_flags() {
        assert_eq!(run(&[]).log_level, 0);
        assert_eq!(run(&["--verbose"]).log_level, 1);
        assert_eq!(run(&["-v"]).log_level, 1);
        assert_eq!(run(&["--debug"]).log_level, 2);
        // debug implies verbose-level output; verbose before debug stays debug.
        assert_eq!(run(&["--verbose", "--debug"]).log_level, 2);
        assert_eq!(run(&["--debug", "--verbose"]).log_level, 2);
    }

    #[test]
    fn rss_limit_flags_default_and_override() {
        let d = run(&[]);
        assert_eq!(d.rss_max_feed_bytes, crate::rss::DEFAULT_MAX_FEED_BODY);
        assert_eq!(
            d.rss_max_torrent_bytes,
            crate::rss::DEFAULT_MAX_TORRENT_BODY
        );
        assert_eq!(d.rss_max_items, crate::rss::DEFAULT_MAX_ITEMS_PER_FEED);

        let o = run(&[
            "--rss-max-feed-bytes",
            "1024",
            "--rss-max-torrent-bytes=2048",
            "--rss-max-items",
            "7",
        ]);
        assert_eq!(o.rss_max_feed_bytes, 1024);
        assert_eq!(o.rss_max_torrent_bytes, 2048);
        assert_eq!(o.rss_max_items, 7);
        assert_eq!(o.rss_limits().max_items, 7);
    }

    #[test]
    fn rss_flags_repeat_and_parse() {
        let o = run(&[
            "-f",
            "https://a.xml",
            "--rss",
            "https://b.xml",
            "--rss-refresh",
            "600",
            "--rss-timeout=15",
        ]);
        assert_eq!(o.rss_urls, vec!["https://a.xml", "https://b.xml"]);
        assert_eq!(o.refresh_interval, 600);
        assert_eq!(o.rss_timeout, 15);
        assert!(!o.load_path_explicit);
    }

    #[test]
    fn glued_rss_flag() {
        assert_eq!(run(&["-fhttps://a.xml"]).rss_urls, vec!["https://a.xml"]);
    }

    #[test]
    fn refresh_zero_allowed_negative_rejected() {
        assert_eq!(run(&["--rss-refresh", "0"]).refresh_interval, 0);
        assert!(parse(args(&["--rss-refresh", "-1"])).is_err());
    }

    #[test]
    fn load_path_explicit_tracking() {
        assert!(run(&["-l", "/x"]).load_path_explicit);
        assert!(!run(&[]).load_path_explicit);
    }

    #[test]
    fn help_flag() {
        assert!(matches!(parse(args(&["--help"])), Ok(ParseResult::Help(_))));
        assert!(matches!(parse(args(&["-h"])), Ok(ParseResult::Help(_))));
    }

    #[test]
    fn long_flags_with_space_and_equals() {
        assert_eq!(run(&["--port", "1234"]).port, 1234);
        assert_eq!(run(&["--port=4321"]).port, 4321);
        assert_eq!(run(&["-p", "9999"]).port, 9999);
    }

    #[test]
    fn load_and_save_paths() {
        let o = run(&["-l", "/torrents", "-s", "/save"]);
        assert_eq!(o.load_path, "/torrents");
        assert_eq!(o.save_path, "/save");
    }

    #[test]
    fn rate_conversion() {
        assert_eq!(run(&["-d", "100"]).max_download_rate, 100_000);
        assert_eq!(run(&["-u", "0"]).max_upload_rate, -1);
        assert_eq!(run(&["-d", "-5"]).max_download_rate, -1);
    }

    #[test]
    fn port_sanitization_via_cli() {
        assert_eq!(run(&["-p", "0"]).port, 6881);
        assert_eq!(run(&["-p", "65536"]).port, 6881);
        assert_eq!(run(&["-p", "65535"]).port, 65535);
    }

    #[test]
    fn unknown_option_errors() {
        assert!(parse(args(&["--bogus"])).is_err());
    }

    #[test]
    fn glued_short_option_values() {
        assert_eq!(run(&["-p6881"]).port, 6881);
        assert_eq!(run(&["-l/torrents"]).load_path, "/torrents");
        assert_eq!(run(&["-s/save"]).save_path, "/save");
        assert_eq!(run(&["-d100"]).max_download_rate, 100_000);
        // A glued value containing '=' keeps the whole value (optparse parity).
        assert_eq!(run(&["-l/path=x"]).load_path, "/path=x");
        // Real optparse does NOT strip a leading '=' from a glued short value:
        // `-l=/x` yields load_path "=/x" and `-p=6881` is an invalid integer.
        // Verified against Python's optparse; keep this parity.
        assert_eq!(run(&["-l=/x"]).load_path, "=/x");
        assert!(parse(args(&["-p=6881"])).is_err());
    }

    #[test]
    fn positional_arguments_are_ignored() {
        // optparse collected (and ignored) non-option tokens; options after a
        // positional are still applied.
        let o = run(&["/opt/torrents", "-p", "7000"]);
        assert_eq!(o.port, 7000);
        assert_eq!(run(&["--", "--port", "7000"]).port, 6881);
    }

    #[test]
    fn oversized_numeric_values_fall_back() {
        // Python's int() is arbitrary-precision; huge ports fall back to default
        // rather than erroring.
        assert_eq!(run(&["-p", "99999999999999999999"]).port, 6881);
        // Huge connection limits saturate rather than erroring.
        assert_eq!(
            run(&["-c", "99999999999999999999"]).connections_limit,
            i64::MAX
        );
    }

    #[test]
    fn parsed_ports_match_sanitize() {
        for p in ["0", "1", "6881", "65535", "65536", "-5"] {
            assert_eq!(run(&["-p", p]).port, sanitize_port(p.parse().unwrap()));
        }
    }

    #[test]
    fn sanitize_port_bounds() {
        assert_eq!(sanitize_port(-1), 6881);
        assert_eq!(sanitize_port(0), 6881);
        assert_eq!(sanitize_port(1), 1);
        assert_eq!(sanitize_port(65535), 65535);
        assert_eq!(sanitize_port(65536), 6881);
    }

    #[test]
    fn convert_rate_limit_bounds() {
        assert_eq!(convert_rate_limit(0.0), -1);
        assert_eq!(convert_rate_limit(-5.0), -1);
        assert_eq!(convert_rate_limit(1.0), 1000);
        assert_eq!(convert_rate_limit(2.5), 2500);
    }

    #[test]
    fn proxy_parsing() {
        assert_eq!(parse_proxy_host(""), None);
        assert_eq!(
            parse_proxy_host("1.2.3.4:8080"),
            Some(Proxy {
                host: "1.2.3.4".into(),
                port: 8080
            })
        );
        assert_eq!(
            parse_proxy_host("badproxy"),
            Some(Proxy {
                host: "badproxy".into(),
                port: 8080
            })
        );
        assert_eq!(
            parse_proxy_host("host:notaport"),
            Some(Proxy {
                host: "host".into(),
                port: 8080
            })
        );
        assert_eq!(
            parse_proxy_host("1.2.3.4:99999"),
            Some(Proxy {
                host: "1.2.3.4".into(),
                port: 8080
            })
        );
    }
}
