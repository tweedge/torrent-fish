// Integration test: run the real binary with an RSS feed served from a local
// HTTP server, verify that (1) a torrent advertised only by the feed is served
// to a magnet-only peer, (2) a failed feed refresh keeps serving the existing
// torrent, and (3) zero payload bytes are downloaded. No external tools.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/big-buck-bunny.torrent"
);

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_torrent-fish"))
}

fn tempdir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "tf-rss-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A tiny HTTP/1.1 server: `/feed.xml` returns the current feed body, and
/// `/torrent` returns the vendored torrent. `feed_ok=false` makes the feed
/// return HTTP 500 to simulate a transient failure.
struct Server {
    port: u16,
    feed: Arc<std::sync::Mutex<Vec<u8>>>,
    feed_ok: Arc<AtomicBool>,
    hits: Arc<AtomicUsize>,
}

impl Server {
    fn start(feed: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let feed = Arc::new(std::sync::Mutex::new(feed));
        let feed_ok = Arc::new(AtomicBool::new(true));
        let hits = Arc::new(AtomicUsize::new(0));
        let torrent = std::fs::read(FIXTURE).unwrap();

        let (feed_c, ok_c, hits_c) = (feed.clone(), feed_ok.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let (feed, ok, hits, torrent) = (
                    feed_c.clone(),
                    ok_c.clone(),
                    hits_c.clone(),
                    torrent.clone(),
                );
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request = String::new();
                    reader.read_line(&mut request).ok();
                    // Drain headers.
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let path = request.split_whitespace().nth(1).unwrap_or("/");
                    if path.starts_with("/feed.xml") {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let body = feed.lock().unwrap().clone();
                        if ok.load(Ordering::SeqCst) {
                            respond(&mut stream, "200 OK", "application/rss+xml", &body);
                        } else {
                            respond(
                                &mut stream,
                                "500 Internal Server Error",
                                "text/plain",
                                b"nope",
                            );
                        }
                    } else if path.starts_with("/torrent") {
                        respond(&mut stream, "200 OK", "application/x-bittorrent", &torrent);
                    } else {
                        respond(&mut stream, "404 Not Found", "text/plain", b"");
                    }
                });
            }
        });

        Server {
            port,
            feed,
            feed_ok,
            hits,
        }
    }

    fn feed_url(&self) -> String {
        format!("http://127.0.0.1:{}/feed.xml", self.port)
    }

    fn set_feed(&self, body: &[u8]) {
        *self.feed.lock().unwrap() = body.to_vec();
    }

    fn set_ok(&self, ok: bool) {
        self.feed_ok.store(ok, Ordering::SeqCst);
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn respond(stream: &mut std::net::TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).ok();
    stream.write_all(body).ok();
}

fn feed_with(url_path: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0"?><rss version="2.0"><channel><title>t</title>
        <item><title>Shark</title>
          <enclosure url="{url_path}" type="application/x-bittorrent"/></item>
        </channel></rss>"#
    )
    .into_bytes()
}

#[derive(Default, Debug)]
struct Metrics {
    total_payload_download: i64,
    has_metadata: bool,
    served: u16,
}

fn read_metrics(child: &mut Child) -> Option<Metrics> {
    let reader = BufReader::new(child.stdout.take()?);
    let mut m = Metrics::default();
    for line in reader.lines().map_while(Result::ok) {
        if let Some(rest) = line.strip_prefix("METRIC ") {
            if let Some((k, v)) = rest.split_once('=') {
                match k {
                    "total_payload_download" => m.total_payload_download = v.parse().ok()?,
                    "has_metadata" => m.has_metadata = v == "1",
                    "serve" => m.served = v.parse().ok()?,
                    _ => {}
                }
            }
        }
        if line == "METRICS_END" {
            return Some(m);
        }
    }
    None
}

fn probe_metadata(torrent: &Path, port: u16) -> Option<String> {
    probe_metadata_timeout(torrent, port, 20_000)
}

fn probe_metadata_timeout(torrent: &Path, port: u16, timeout_ms: u64) -> Option<String> {
    let out = Command::new(bin())
        .arg("--probe-metadata")
        .arg(torrent)
        .arg(port.to_string())
        .arg(timeout_ms.to_string())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("PROBE_OK ").map(|s| s.to_string()))
        .filter(|_| out.status.success())
}

#[test]
fn serves_feed_torrent_with_no_payload() {
    let dir = tempdir("feed");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();
    let staged = dir.join("big-buck-bunny.torrent");
    std::fs::copy(FIXTURE, &staged).unwrap();

    let server = Server::start(feed_with("/torrent"));
    let port = 17861u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-allow-private")
        .arg("--rss-refresh")
        .arg("0")
        .env("TF_METRICS", "1")
        .env("TF_METRICS_SECS", "4")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    // Wait for the torrent to be added and served.
    std::thread::sleep(Duration::from_millis(1200));
    assert!(server.hits() >= 1, "feed was never fetched");

    let served_name = probe_metadata(&staged, port);
    let metrics = read_metrics(&mut child).expect("metrics output");
    let _ = child.wait();

    assert_eq!(
        served_name.as_deref(),
        Some("Big Buck Bunny"),
        "magnet peer did not receive metadata for a feed-sourced torrent"
    );
    assert!(metrics.has_metadata, "served torrent lacks metadata");
    assert_eq!(metrics.served, port, "unexpected listen port");
    assert_eq!(
        metrics.total_payload_download, 0,
        "torrent-fish downloaded payload data"
    );

    // Nothing downloaded to the save path.
    if save.exists() {
        let entries: Vec<_> = std::fs::read_dir(&save).unwrap().flatten().collect();
        assert!(entries.is_empty(), "torrent-fish wrote data to save path");
    }
}

#[test]
fn survives_failed_feed_refresh() {
    // No TF_METRICS: run the real steady-state loop so periodic refreshes
    // actually execute. After flipping the feed to HTTP 500, at least one
    // refresh must have happened while failing, and the torrent must keep
    // serving.
    let dir = tempdir("survive");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();
    let staged = dir.join("big-buck-bunny.torrent");
    std::fs::copy(FIXTURE, &staged).unwrap();

    let server = Server::start(feed_with("/torrent"));
    let port = 17865u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-allow-private")
        .arg("--rss-refresh")
        .arg("1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        probe_metadata(&staged, port).as_deref(),
        Some("Big Buck Bunny"),
        "torrent was not served at startup"
    );

    // Flip to failing; capture hits, wait >1 refresh interval, and confirm a
    // refresh actually ran while the feed was failing.
    server.set_ok(false);
    let hits_before = server.hits();
    std::thread::sleep(Duration::from_millis(2500));
    let hits_after = server.hits();

    let still_served = probe_metadata(&staged, port);
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        hits_after > hits_before,
        "no refresh occurred while the feed was failing (test does not exercise the failure path)"
    );
    assert_eq!(
        still_served.as_deref(),
        Some("Big Buck Bunny"),
        "torrent stopped serving after a failed feed refresh"
    );
}

#[test]
fn periodic_refresh_discovers_new_torrent() {
    // Feed starts empty; after startup we publish an item and rely on the
    // periodic refresh to pick it up and serve it.
    let dir = tempdir("refresh");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();
    let staged = dir.join("big-buck-bunny.torrent");
    std::fs::copy(FIXTURE, &staged).unwrap();

    let server = Server::start(b"<?xml version=\"1.0\"?><rss><channel></channel></rss>".to_vec());
    let port = 17863u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-allow-private")
        .arg("--rss-refresh")
        .arg("1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    std::thread::sleep(Duration::from_millis(1200));
    let before = server.hits();
    server.set_feed(&feed_with("/torrent"));

    // Give the periodic refresh time to run and add the torrent.
    std::thread::sleep(Duration::from_millis(2500));
    let served = probe_metadata(&staged, port);
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        server.hits() > before,
        "feed was not refreshed periodically"
    );
    assert_eq!(
        served.as_deref(),
        Some("Big Buck Bunny"),
        "torrent added on a later refresh was not served"
    );
}

#[test]
fn removes_torrent_dropped_from_feed() {
    // Start with the torrent advertised; then empty the feed. After a refresh
    // the torrent must no longer be served.
    let dir = tempdir("remove");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();
    let staged = dir.join("big-buck-bunny.torrent");
    std::fs::copy(FIXTURE, &staged).unwrap();

    let server = Server::start(feed_with("/torrent"));
    let port = 17864u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-allow-private")
        .arg("--rss-refresh")
        .arg("1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        probe_metadata(&staged, port).is_some(),
        "torrent was not served before removal"
    );

    // Empty the feed and let a refresh prune the torrent.
    server.set_feed(b"<?xml version=\"1.0\"?><rss><channel></channel></rss>");
    std::thread::sleep(Duration::from_millis(2500));

    let after = probe_metadata_timeout(&staged, port, 3_000);
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        after.is_none(),
        "torrent dropped from the feed was still being served"
    );
}

#[test]
fn blocks_loopback_feed_without_allow_private() {
    // The feed server is on 127.0.0.1. Without --rss-allow-private the SSRF
    // guard must refuse to connect, the process must stay up, and nothing is
    // served. This proves untrusted feeds cannot steer us at internal services.
    let dir = tempdir("ssrf");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();

    let server = Server::start(feed_with("/torrent"));
    let port = 17866u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-refresh")
        .arg("0")
        .env("TF_METRICS", "1")
        .env("TF_METRICS_SECS", "2")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    let metrics = read_metrics(&mut child).expect("metrics output");
    let status = child.wait().unwrap();
    assert!(status.success(), "process exited unsuccessfully");
    assert!(
        !metrics.has_metadata,
        "a loopback feed should not have been fetched without --rss-allow-private"
    );
    assert_eq!(server.hits(), 0, "SSRF guard did not block loopback fetch");
}

#[test]
fn ignores_invalid_feed_without_quitting() {
    // A feed that is never valid: the process must stay up (not exit non-zero
    // on its own) and produce metrics normally.
    let dir = tempdir("badfeed");
    let save = dir.join("save");
    std::fs::create_dir_all(&save).unwrap();

    let server = Server::start(b"not xml at all <<<".to_vec());
    let port = 17862u16;
    let mut child = Command::new(bin())
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("--rss")
        .arg(server.feed_url())
        .arg("--rss-allow-private")
        .arg("--rss-refresh")
        .arg("0")
        .env("TF_METRICS", "1")
        .env("TF_METRICS_SECS", "2")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    let metrics = read_metrics(&mut child).expect("metrics output");
    let status = child.wait().unwrap();
    assert!(
        status.success(),
        "process exited unsuccessfully on bad feed"
    );
    assert_eq!(metrics.total_payload_download, 0);
}
